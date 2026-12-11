use super::criteria::{meaningful_date, Dates};
use crate::review::{artifacts, inventory};
use anyhow::{bail, Context, Result};
use ignore::{WalkBuilder, WalkState};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn scan_root(home: &Path, root: &Path, include_outputs: bool) -> Result<PathBuf> {
    let root = inventory::home_scan_dir(home, root)?;
    if root.strip_prefix(home)?.iter().any(excluded) {
        bail!("Choose a folder under your home directory outside hidden or Library directories");
    }
    if !include_outputs
        && root
            .ancestors()
            .take_while(|path| *path != home)
            .any(build_output)
    {
        bail!(
            "Choose a personal folder. To scan build output, enable Include project build output."
        );
    }
    fs::read_dir(&root).with_context(|| format!("Could not read the selected folder: {root:?}"))?;
    Ok(root)
}

pub(super) fn visit<F: FnMut(Option<(PathBuf, u64, Dates)>) + Send>(
    root: &Path,
    include_outputs: bool,
    make_observer: impl Fn() -> F + Sync,
) {
    let mut walker = WalkBuilder::new(root);
    let scan_root = root.to_owned();
    walker
        .threads(std::thread::available_parallelism().map_or(1, |count| count.get().min(4)))
        .standard_filters(false)
        .follow_links(false)
        .same_file_system(true)
        .filter_entry(move |entry| entry.path() == scan_root || !excluded(entry.file_name()));
    walker.build_parallel().run(|| {
        let mut observe = make_observer();
        Box::new(move |item| {
            let Ok(entry) = item else {
                observe(None);
                return WalkState::Continue;
            };
            #[cfg(windows)]
            if entry.file_type().is_some_and(|kind| kind.is_dir())
                && fs::symlink_metadata(entry.path()).is_ok_and(|meta| inventory::is_link(&meta))
            {
                return WalkState::Skip;
            }
            // Marker checks can block on filesystem metadata. Perform them on
            // the distributed directory workers rather than serially while a
            // parent directory is scheduling all of its children.
            if !include_outputs
                && entry.depth() != 0
                && entry.file_type().is_some_and(|kind| kind.is_dir())
                && build_output(entry.path())
            {
                return WalkState::Skip;
            }
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                return WalkState::Continue;
            }
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                observe(None);
                return WalkState::Continue;
            };
            if !metadata.is_file()
                || inventory::is_link(&metadata)
                || artifacts::protected(entry.path())
            {
                return WalkState::Continue;
            }
            let dates = Dates {
                modified: meaningful_date(metadata.modified()),
                accessed: meaningful_date(metadata.accessed()),
                created: meaningful_date(metadata.created()),
            };
            observe(Some((entry.into_path(), metadata.len(), dates)));
            WalkState::Continue
        })
    });
}

// Generic names such as target and dist also occur in personal folders.
fn build_output(dir: &Path) -> bool {
    let Some(parent) = dir.parent() else {
        return false;
    };
    match dir.file_name().and_then(OsStr::to_str) {
        Some("target") => {
            parent.join("Cargo.toml").is_file()
                || (dir.join("CACHEDIR.TAG").is_file() && dir.join(".rustc_info.json").is_file())
        }
        Some("dist" | "build") => {
            parent.join("package.json").is_file()
                || parent.join("CMakeLists.txt").is_file()
                || parent.join("build.gradle").is_file()
                || parent.join("build.gradle.kts").is_file()
        }
        Some("__pycache__") => true,
        _ => false,
    }
}

fn excluded(name: &OsStr) -> bool {
    name.to_string_lossy().starts_with('.')
        || name.eq_ignore_ascii_case("Library")
        || name == "node_modules"
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn open_state(path: PathBuf) -> &'static str {
    use std::process::{Command, Stdio};
    let program = if cfg!(target_os = "macos") {
        "/usr/sbin/lsof"
    } else {
        "lsof"
    };
    match Command::new(program)
        .args(["-nP", "-t", "--"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) if !output.stdout.is_empty() => "currently_open",
        Ok(output) if output.status.code() == Some(1) && output.stderr.is_empty() => {
            "not_seen_open"
        }
        _ => "unknown",
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn open_state(_: PathBuf) -> &'static str {
    "not_checked"
}
