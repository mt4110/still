use anyhow::{ensure, Context, Result};
use objc2::rc::autoreleasepool;
use objc2_foundation::{NSFileManager, NSURL};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, RenameFlags, Stat};
use std::ffi::{CStr, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::ptr::NonNull;

pub(super) const STAGE_PREFIX: &str = ".still-trash-";
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Identity {
    device: u64,
    inode: u64,
    birth: (i64, i64),
}

impl Identity {
    fn of(stat: &Stat) -> Self {
        Self {
            device: stat.st_dev as u64,
            inode: stat.st_ino,
            birth: (stat.st_birthtime, stat.st_birthtime_nsec),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::review) struct Selected {
    entry: Identity,
    parent: Identity,
    directory: bool,
}

impl Selected {
    pub(in crate::review) fn capture(path: &Path, directory: bool) -> Result<Self> {
        let parent = open_dir(path.parent().context("Missing parent")?)?;
        let stat = stat_entry(&parent, name(path)?)?;
        let expected = if directory {
            FileType::Directory
        } else {
            FileType::RegularFile
        };
        ensure!(
            FileType::from_raw_mode(stat.st_mode) == expected,
            "Item type changed"
        );
        Ok(Self {
            entry: Identity::of(&stat),
            parent: Identity::of(&fs::fstat(&parent)?),
            directory,
        })
    }

    fn verify(self, parent: &OwnedFd, name: &OsStr) -> Result<()> {
        ensure!(
            Identity::of(&fs::fstat(parent)?) == self.parent,
            "Original parent changed"
        );
        ensure!(
            Identity::of(&stat_entry(parent, name)?) == self.entry,
            "Selected item changed"
        );
        ensure!(
            self.entry.device == self.parent.device,
            "Item is on another volume"
        );
        Ok(())
    }
}

pub(in crate::review) struct Receipt {
    pub original: PathBuf,
    trash: PathBuf,
    selection: Selected,
    staged_restore: Option<(PathBuf, Identity)>,
    unmatched_stage: Option<PathBuf>,
}

pub(super) fn move_one(
    path: &Path,
    selected: Selected,
    check_directory: impl FnOnce(&Path) -> Result<()>,
) -> Result<Receipt> {
    move_one_with(path, selected, check_directory, move_to_system_trash)
}

pub(super) fn move_one_with(
    path: &Path,
    selected: Selected,
    check_directory: impl FnOnce(&Path) -> Result<()>,
    recycle: impl FnOnce(&Path, bool) -> Result<PathBuf>,
) -> Result<Receipt> {
    let parent_path = path.parent().context("Missing parent")?;
    let parent = open_dir(parent_path)?;
    let leaf = name(path)?;
    selected.verify(&parent, leaf)?;
    let stage_name = format!("{STAGE_PREFIX}{}", uuid::Uuid::new_v4());
    let stage_path = parent_path.join(&stage_name);
    fs::mkdirat(&parent, stage_name.as_str(), Mode::RWXU)?;
    let stage = fs::openat(&parent, stage_name.as_str(), DIRECTORY, Mode::empty())?;
    let staged_path = stage_path.join(leaf);
    let result = (|| {
        fs::renameat_with(&parent, leaf, &stage, leaf, RenameFlags::NOREPLACE)?;
        let moved = (|| {
            ensure!(
                Identity::of(&stat_entry(&stage, leaf)?) == selected.entry,
                "Item changed during staging"
            );
            ensure!(
                Identity::of(&fs::fstat(&open_dir(&stage_path)?)?)
                    == Identity::of(&fs::fstat(&stage)?),
                "Staging folder changed"
            );
            if selected.directory {
                check_directory(&staged_path)?;
            }
            recycle(&staged_path, selected.directory)
        })();
        let trash = match moved {
            Ok(trash) => trash,
            Err(error) => {
                fs::renameat_with(&stage, leaf, &parent, leaf, RenameFlags::NOREPLACE)
                    .with_context(|| {
                        format!("{error:#}; check Trash and the staged location {staged_path:?}")
                    })?;
                return Err(error);
            }
        };
        Ok(Receipt {
            original: path.to_owned(),
            trash,
            selection: selected,
            staged_restore: None,
            unmatched_stage: None,
        })
    })();
    // Remove only the empty directory we created. Leave any file behind on failure.
    remove_empty_stage(&parent, &stage_name, &stage);
    result
}

#[cfg(feature = "desktop-e2e")]
pub(super) fn move_inside_fixture(
    path: &Path,
    selected: Selected,
    trash: &Path,
    check_directory: impl FnOnce(&Path) -> Result<()>,
) -> Result<Receipt> {
    move_one_with(path, selected, check_directory, |staged, _| {
        let source = open_dir(staged.parent().context("Missing fixture stage")?)?;
        let destination = open_dir(trash)?;
        let leaf = name(staged)?;
        fs::renameat_with(&source, leaf, &destination, leaf, RenameFlags::NOREPLACE)?;
        Ok(trash.join(leaf))
    })
}

impl Receipt {
    #[cfg(feature = "desktop-e2e")]
    pub(in crate::review) fn trash_path(&self) -> &Path {
        &self.trash
    }

    pub(in crate::review) fn is_directory(&self) -> bool {
        self.selection.directory
    }

    pub(in crate::review) fn restore(&mut self) -> Result<()> {
        if let Some(path) = &self.unmatched_stage {
            match std::fs::symlink_metadata(path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    self.unmatched_stage = None
                }
                _ => anyhow::bail!(
                    "A changed item remains at {path:?}. Resolve it in Finder before retrying"
                ),
            }
        }
        if self.staged_restore.is_some() {
            return self.finish_staged_restore();
        }
        // Access to the exact item can be granted by macOS when we trash it.
        // Opening its parent would require permission to enumerate other Trash entries.
        ensure!(
            Identity::of(&stat_entry(fs::CWD, self.trash.as_os_str())?) == self.selection.entry,
            "Trash item changed"
        );
        self.restore_via(|path, _, stage| {
            fs::renameat_with(fs::CWD, path, stage, name(path)?, RenameFlags::NOREPLACE)?;
            Ok(())
        })
    }

    fn restore_via(
        &mut self,
        move_item: impl FnOnce(&Path, &Path, &OwnedFd) -> Result<()>,
    ) -> Result<()> {
        let parent_path = self.original.parent().context("Missing original parent")?;
        let parent = open_dir(parent_path)?;
        ensure!(
            Identity::of(&fs::fstat(&parent)?) == self.selection.parent,
            "Original folder changed"
        );
        let original = name(&self.original)?;
        match fs::statat(&parent, original, AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT) => {}
            Ok(_) => anyhow::bail!("An item already exists at the original location"),
            Err(error) => return Err(error.into()),
        }
        let stage_name = format!("{STAGE_PREFIX}{}", uuid::Uuid::new_v4());
        let stage_path = parent_path.join(&stage_name);
        fs::mkdirat(&parent, stage_name.as_str(), Mode::RWXU)?;
        let stage = fs::openat(&parent, stage_name.as_str(), DIRECTORY, Mode::empty())?;
        let result = (|| {
            let stage_id = Identity::of(&fs::fstat(&stage)?);
            ensure!(
                Identity::of(&fs::fstat(&open_dir(&stage_path)?)?) == stage_id,
                "Staging folder changed"
            );
            let moved = move_item(&self.trash, &stage_path, &stage);
            let moved_name = name(&self.trash)?;
            if let Ok(entry) = fs::statat(&stage, moved_name, AtFlags::SYMLINK_NOFOLLOW) {
                if Identity::of(&entry) != self.selection.entry {
                    let rollback = fs::renameat_with(
                        &stage,
                        moved_name,
                        fs::CWD,
                        &self.trash,
                        RenameFlags::NOREPLACE,
                    );
                    if let Err(error) = rollback {
                        self.unmatched_stage = Some(stage_path.join(moved_name));
                        return Err(error).context(
                            "Trash item changed during restore and could not be put back",
                        );
                    }
                    anyhow::bail!("Trash item changed during restore and was put back in Trash");
                }
                self.staged_restore = Some((stage_path.clone(), stage_id));
            }
            moved?;
            self.finish_staged_restore()
        })();
        remove_empty_stage(&parent, &stage_name, &stage);
        result.with_context(|| {
            format!("Restore failed. Check Trash or the staging folder {stage_path:?}")
        })
    }

    fn finish_staged_restore(&mut self) -> Result<()> {
        let (stage_path, stage_id) = self
            .staged_restore
            .as_ref()
            .context("The original item was not found in the staging folder")?;
        let parent = open_dir(self.original.parent().context("Missing original parent")?)?;
        let stage = open_dir(stage_path)?;
        let moved_name = name(&self.trash)?;
        ensure!(
            Identity::of(&fs::fstat(&parent)?) == self.selection.parent,
            "Original folder changed"
        );
        ensure!(
            Identity::of(&fs::fstat(&stage)?) == *stage_id
                && Identity::of(&stat_entry(&stage, moved_name)?) == self.selection.entry,
            "The staged item changed"
        );
        fs::renameat_with(&stage, moved_name, &parent, name(&self.original)?, RenameFlags::NOREPLACE)
            .with_context(|| format!("The original location is occupied or unavailable. The item remains at {stage_path:?}"))?;
        if let Some(directory) = name(stage_path)?.to_str() {
            remove_empty_stage(&parent, directory, &stage);
        }
        self.staged_restore = None;
        Ok(())
    }
}

pub(super) fn is_permission_denied(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<rustix::io::Errno>()
        .is_some_and(|error| matches!(*error, rustix::io::Errno::PERM | rustix::io::Errno::ACCESS))
}

fn remove_empty_stage(parent: &OwnedFd, stage_name: &str, stage: &OwnedFd) {
    if fs::statat(parent, stage_name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|existing| {
        fs::fstat(stage).is_ok_and(|opened| Identity::of(&existing) == Identity::of(&opened))
    }) {
        let _ = fs::unlinkat(parent, stage_name, AtFlags::REMOVEDIR);
    }
}

fn open_dir(path: &Path) -> Result<OwnedFd> {
    ensure!(path.is_absolute(), "Expected an absolute path");
    let mut dir = fs::open("/", DIRECTORY, Mode::empty())?;
    for component in path.components().skip(1) {
        let Component::Normal(component) = component else {
            anyhow::bail!("Unexpected path component")
        };
        dir = fs::openat(&dir, component, DIRECTORY, Mode::empty())?;
    }
    Ok(dir)
}

fn name(path: &Path) -> Result<&OsStr> {
    path.file_name().context("Missing file name")
}

fn stat_entry(parent: impl rustix::fd::AsFd, name: &OsStr) -> Result<Stat> {
    let stat = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    ensure!(
        matches!(
            FileType::from_raw_mode(stat.st_mode),
            FileType::RegularFile | FileType::Directory
        ),
        "Expected a regular file or folder"
    );
    Ok(stat)
}

fn move_to_system_trash(path: &Path, directory: bool) -> Result<PathBuf> {
    let input = CString::new(path.as_os_str().as_bytes())?;
    autoreleasepool(|_| {
        // Foundation reads the NUL-terminated bytes during URL construction.
        let url = unsafe {
            NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(
                NonNull::from(input.as_c_str()).cast(),
                directory,
                None,
            )
        };
        let mut trashed = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut trashed))
            .map_err(|error| anyhow::anyhow!("{}", error.localizedDescription()))?;
        let trashed = trashed.context("Moved to Trash without a location for Undo")?;
        // The file-system representation is valid while retaining the URL.
        let bytes = unsafe { CStr::from_ptr(trashed.fileSystemRepresentation().as_ptr()) };
        Ok(PathBuf::from(OsStr::from_bytes(bytes.to_bytes())))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn restore_checks_identity_and_never_overwrites_an_occupied_destination() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let original = root.join("original");
        let trash = root.join("mock-trash");
        fs::write(&original, b"original")?;
        let selection = Selected::capture(&original, false)?;
        fs::rename(&original, &trash)?;
        let mut receipt = Receipt {
            original: original.clone(),
            trash: trash.clone(),
            selection,
            staged_restore: None,
            unmatched_stage: None,
        };
        fs::write(&original, b"new file")?;
        assert!(receipt.restore().is_err());
        assert_eq!(fs::read(&original)?, b"new file");
        assert_eq!(fs::read(&trash)?, b"original");
        fs::rename(&original, root.join("preserved"))?;
        fs::rename(&trash, root.join("different-place"))?;
        fs::write(&trash, b"different item in Trash")?;
        assert!(receipt.restore().is_err());
        assert!(!original.exists());
        Ok(())
    }

    #[test]
    fn staged_restore_can_retry_a_collision() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let original = root.join("original");
        let trash = root.join("mock-trash");
        fs::write(&original, b"original")?;
        let selection = Selected::capture(&original, false)?;
        fs::rename(&original, &trash)?;
        let mut receipt = Receipt {
            original: original.clone(),
            trash,
            selection,
            staged_restore: None,
            unmatched_stage: None,
        };
        let result = receipt.restore_via(|source, stage, _| {
            fs::rename(source, stage.join(name(source)?))?;
            fs::write(&original, b"recreated while restoring")?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&original)?, b"recreated while restoring");
        fs::rename(&original, root.join("preserved"))?;
        receipt.restore()?;
        assert_eq!(fs::read(&original)?, b"original");
        assert!(receipt.staged_restore.is_none());
        Ok(())
    }

    #[test]
    fn a_changed_trash_item_is_returned_without_overwriting_the_original() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let original = root.join("original");
        let trash = root.join("trash-item");
        fs::write(&original, b"selected")?;
        let selection = Selected::capture(&original, false)?;
        fs::rename(&original, root.join("selected-still-in-trash"))?;
        fs::write(&trash, b"replacement")?;
        let mut receipt = Receipt {
            original: original.clone(),
            trash: trash.clone(),
            selection,
            staged_restore: None,
            unmatched_stage: None,
        };
        let error = receipt
            .restore_via(|source, stage, _| {
                fs::rename(source, stage.join(name(source)?))?;
                Ok(())
            })
            .unwrap_err();
        assert!(format!("{error:#}").contains("put back in Trash"));
        assert_eq!(fs::read(trash)?, b"replacement");
        assert!(!original.exists());
        assert_eq!(fs::read(root.join("selected-still-in-trash"))?, b"selected");
        assert!(receipt.staged_restore.is_none());
        Ok(())
    }

    #[test]
    fn a_reoccupied_trash_path_keeps_the_staging_location_on_retry() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let original = root.join("original");
        let trash = root.join("trash-item");
        fs::write(&original, b"selected")?;
        let selection = Selected::capture(&original, false)?;
        fs::rename(&original, root.join("selected-still-in-trash"))?;
        fs::write(&trash, b"replacement")?;
        let mut receipt = Receipt {
            original: original.clone(),
            trash: trash.clone(),
            selection,
            staged_restore: None,
            unmatched_stage: None,
        };
        assert!(receipt
            .restore_via(|source, stage, _| {
                fs::rename(source, stage.join(name(source)?))?;
                fs::write(source, b"new Trash entry")?;
                Ok(())
            })
            .is_err());
        let staged_item = receipt.unmatched_stage.clone().unwrap();
        assert_eq!(fs::read(&staged_item)?, b"replacement");
        let error = receipt.restore().unwrap_err();
        assert!(format!("{error:#}").contains(staged_item.to_str().unwrap()));
        assert_eq!(fs::read(trash)?, b"new Trash entry");
        assert!(!original.exists());
        Ok(())
    }

    #[test]
    fn a_folder_with_protected_children_is_returned_before_recycling() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let folder = root.join("folder");
        fs::create_dir_all(folder.join("nested"))?;
        let protected = folder.join("nested/.env");
        fs::write(&protected, b"synthetic configuration")?;
        let selection = Selected::capture(&folder, true)?;
        let result = move_one_with(
            &folder,
            selection,
            crate::review::artifacts::check_trash_directory,
            |_, _| panic!("protected folder must not reach Trash"),
        );
        assert!(result.is_err());
        assert_eq!(fs::read(protected)?, b"synthetic configuration");
        assert_eq!(fs::read_dir(root)?.count(), 1);
        Ok(())
    }

    #[test]
    #[ignore = "moves and restores synthetic fixtures in the logged-in user's macOS Trash"]
    fn file_and_folder_round_trip_through_the_native_trash() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let suffix = uuid::Uuid::new_v4();
        let file = root.join(format!("still-test-{suffix}.txt"));
        let dir = root.join(format!("still-test-{suffix}"));
        fs::write(&file, b"generated fixture")?;
        fs::create_dir(&dir)?;
        fs::write(dir.join("inside"), b"generated child")?;
        // Attempt both moves and always attempt to restore everything that moved.
        let outcomes = [(&file, false), (&dir, true)].map(|(path, directory)| {
            move_one(path, Selected::capture(path, directory)?, |_| Ok(()))
        });
        let restored = outcomes.map(|outcome| {
            let mut receipt = outcome?;
            let left_source = !receipt.original.exists();
            receipt.restore()?;
            ensure!(left_source, "Original item remained after Trash move");
            Ok::<_, anyhow::Error>(())
        });
        for result in restored {
            result?;
        }
        assert_eq!(fs::read(file)?, b"generated fixture");
        assert_eq!(fs::read(dir.join("inside"))?, b"generated child");
        Ok(())
    }
}
