mod macos;

use super::{artifacts, inventory, keep::KeepRules};
use anyhow::ensure;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use macos::{is_permission_denied, move_one, STAGE_PREFIX};
pub(super) use macos::{Receipt, Selected};

#[derive(Default)]
pub(super) struct MoveResult {
    pub moved: Vec<Receipt>,
    pub errors: Vec<(PathBuf, anyhow::Error)>,
}

pub(super) fn allowed(root: &Path, path: &Path) -> bool {
    path != root
        && path.starts_with(root)
        && !path.ancestors().any(|part| {
            artifacts::protected(part)
                || part.file_name().is_some_and(|name| {
                    name.eq_ignore_ascii_case(".Trash")
                        || name.eq_ignore_ascii_case(".Trashes")
                        || name.as_encoded_bytes().starts_with(STAGE_PREFIX.as_bytes())
                })
        })
}

pub(super) fn move_selected(root: &Path, selected: BTreeMap<PathBuf, Selected>) -> MoveResult {
    move_using(root, selected, |path, selection| {
        move_one(path, selection, artifacts::check_trash_directory)
    })
}

#[cfg(feature = "desktop-e2e")]
pub(super) fn move_test_selection(
    root: &Path,
    selected: BTreeMap<PathBuf, Selected>,
    trash: &Path,
) -> MoveResult {
    move_using(root, selected, |path, item| {
        macos::move_inside_fixture(path, item, trash, artifacts::check_trash_directory)
    })
}

fn move_using(
    root: &Path,
    selected: BTreeMap<PathBuf, Selected>,
    recycle: impl Fn(&Path, Selected) -> anyhow::Result<Receipt>,
) -> MoveResult {
    let mut result = MoveResult::default();
    let mut moved_paths = std::collections::BTreeSet::new();
    for (path, selection) in &selected {
        if path
            .ancestors()
            .skip(1)
            .any(|parent| moved_paths.contains(parent))
        {
            continue;
        }
        let moved = (|| {
            ensure!(
                inventory::safe_workspace_dir(root)? == root && allowed(root, path),
                "Item is outside the authorized workspace or protected"
            );
            KeepRules::load()?.check(path)?;
            recycle(path, *selection)
        })();
        match moved {
            Ok(receipt) => {
                moved_paths.insert(path.as_path());
                result.moved.push(receipt);
            }
            Err(error) => result.errors.push((path.clone(), error)),
        }
    }
    result
}

pub(super) struct RestoreResult {
    pub restored: Vec<Receipt>,
    pub held: Vec<Receipt>,
    pub errors: Vec<(PathBuf, anyhow::Error)>,
    pub trash_access_denied: bool,
}

pub(super) fn restore(items: Vec<Receipt>) -> RestoreResult {
    let mut result = RestoreResult {
        restored: Vec::new(),
        held: Vec::new(),
        errors: Vec::new(),
        trash_access_denied: false,
    };
    for mut item in items {
        let restored = item.restore();
        result.trash_access_denied |= restored.as_ref().is_err_and(is_permission_denied);
        match restored {
            Ok(()) => result.restored.push(item),
            Err(error) => {
                result.errors.push((item.original.clone(), error));
                result.held.push(item);
            }
        }
    }
    result
}
