use super::super::inventory;
use super::{egui, text, App, Outcome, TableRow, View};

use crate::review::file_trash::{self as use_case, move_selected, Receipt, Selected};
pub(super) use crate::review::file_trash::{allowed, MoveResult};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

struct UndoBatch {
    items: Vec<Receipt>,
    search_rows: Vec<inventory::Row>,
    search_revision: u64,
}

pub(super) struct RestoreResult {
    batch: UndoBatch,
    batch_index: usize,
    restored: Vec<Receipt>,
    errors: Vec<(PathBuf, anyhow::Error)>,
    trash_access_denied: bool,
}

#[derive(Default)]
pub(super) struct Panel {
    pub selected: BTreeMap<PathBuf, Selected>,
    pub changes: super::workspace_events::Changes,
    pub search_revision: u64,
    anchor: Option<PathBuf>,
    focus: Option<(egui::Id, PathBuf)>,
    location: PathBuf,
    view: View,
    enabled_browse: Option<PathBuf>,
    undo: Vec<UndoBatch>,
    notice: Option<String>,
    errors: Vec<(PathBuf, anyhow::Error)>,
    trash_access_denied: bool,
}

impl Panel {
    pub(super) fn focused_row(&self) -> Option<egui::Id> {
        self.focus.as_ref().map(|(id, _)| *id)
    }

    #[cfg(feature = "desktop-e2e")]
    pub(super) fn fixture_in_trash(&self, source: &Path) -> bool {
        self.undo.last().is_some_and(|batch| {
            batch
                .items
                .iter()
                .any(|item| item.original == source && item.trash_path().is_file())
        })
    }

    pub(super) fn reset_workspace(&mut self) {
        self.clear_selection();
        self.changes = Default::default();
        self.search_revision += 1;
    }

    pub(super) fn close_workspace(&mut self) {
        self.reset_workspace();
        self.enabled_browse = None;
    }

    pub(super) fn scanned_root(&mut self, root: &Path) {
        if self
            .enabled_browse
            .as_deref()
            .is_some_and(|enabled| enabled != root)
        {
            self.enabled_browse = None;
        }
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.focus = None;
    }

    pub(super) fn retain_visible(&mut self, rows: &[TableRow], view: View, location: &Path) {
        if self.view != view || self.location != location {
            self.clear_selection();
            self.view = view;
            self.location = location.to_owned();
        }
        if !self.selected.is_empty() {
            let visible: std::collections::BTreeSet<_> =
                rows.iter().filter_map(|row| row.path.as_deref()).collect();
            self.selected
                .retain(|path, _| visible.contains(path.as_path()));
            if self
                .anchor
                .as_ref()
                .is_some_and(|path| !visible.contains(path.as_path()))
            {
                self.anchor = None;
            }
            if self
                .focus
                .as_ref()
                .is_some_and(|(_, path)| !visible.contains(path.as_path()))
            {
                self.focus = None;
            }
        }
    }

    pub(super) fn select(
        &mut self,
        rows: &[TableRow],
        index: usize,
        root: &Path,
        keys: egui::Modifiers,
        secondary: bool,
        focus: egui::Id,
    ) {
        let Some(path) = &rows[index].path else {
            return;
        };
        self.focus = Some((focus, path.clone()));
        if secondary && self.selected.contains_key(path) {
            return;
        }
        let range_start = if keys.shift && !secondary {
            rows.iter().position(|row| {
                row.path
                    .as_ref()
                    .is_some_and(|path| Some(path) == self.anchor.as_ref())
            })
        } else {
            None
        };
        let toggle = keys.mac_cmd && !secondary && range_start.is_none();
        if toggle && self.selected.remove(path).is_some() {
            self.anchor = Some(path.clone());
            return;
        }
        if !keys.mac_cmd || secondary {
            self.selected.clear();
        }
        let start = range_start.unwrap_or(index);
        for row in &rows[start.min(index)..=start.max(index)] {
            if let Some(path) = row.path.as_ref().filter(|path| allowed(root, path)) {
                if !self.selected.contains_key(path) {
                    match Selected::capture(path, row.folder) {
                        Ok(selection) => {
                            self.selected.insert(path.clone(), selection);
                        }
                        Err(error) => self.errors.push((path.clone(), error)),
                    }
                }
            }
        }
        if range_start.is_none() {
            self.anchor = Some(path.clone());
        }
    }
}

impl App {
    pub(super) fn file_trash_root(&self) -> Option<&Path> {
        let scan = self.scan.as_ref()?;
        (self.view != View::Candidates
            && !self.projects.active
            && (scan
                .policy
                .roots
                .iter()
                .any(|root| scan.root.starts_with(root))
                || self.file_trash.enabled_browse.as_deref() == Some(&scan.root)))
        .then_some(&scan.root)
    }

    pub(super) fn file_trash_controls(&mut self, ui: &mut egui::Ui) {
        let ja = self.japanese_reasons;
        if self.view == View::Candidates {
            return;
        }
        let root = self.scan.as_ref().unwrap().root.clone();
        ui.horizontal_wrapped(|ui| {
            if self.file_trash_root().is_none() && self.browse_root.is_some() {
                let allow = ui
                    .button(text(
                        ja,
                        "この場所でゴミ箱への移動を許可",
                        "Allow moving items to Trash here",
                    ))
                    .on_hover_text(super::display(&root));
                #[cfg(feature = "desktop-e2e")]
                super::native_e2e::track(&allow, "allow-trash");
                if allow.clicked() {
                    match inventory::safe_workspace_dir(&root) {
                        Ok(root) => self.file_trash.enabled_browse = Some(root),
                        Err(error) => self.file_trash.errors = vec![(root.clone(), error)],
                    }
                }
            } else if !self.file_trash.selected.is_empty() {
                let count = self.file_trash.selected.len();
                ui.label(if ja {
                    format!("{count} 件選択中")
                } else {
                    format!("{count} selected")
                });
            }
            if self.browse_root.is_some()
                && self.file_trash.enabled_browse.as_deref() == Some(&root)
                && ui
                    .button(text(ja, "読み取り専用に戻す", "Return to read-only"))
                    .clicked()
            {
                self.file_trash.enabled_browse = None;
                self.file_trash.clear_selection();
            }
        });
    }

    pub(super) fn file_trash_status(&mut self, ui: &mut egui::Ui) {
        let ja = self.japanese_reasons;
        ui.horizontal_wrapped(|ui| {
            if !self.file_trash.undo.is_empty() {
                let undo = ui.add_enabled(self.job.is_none(), egui::Button::new(
                    text(ja, "ゴミ箱への移動を取り消す", "Undo Move to Trash")
                ).shortcut_text("⌘Z"));
                #[cfg(feature = "desktop-e2e")]
                super::native_e2e::track(&undo, "undo-file-trash");
                if undo.clicked() {
                    self.undo_file_trash(ui.ctx());
                }
            }
            if self.file_trash.undo.len() > 1 {
                let mut selected = None;
                ui.add_enabled_ui(self.job.is_none(), |ui| {
                    ui.menu_button(text(ja, "ゴミ箱への移動履歴", "Trash move history"), |ui| {
                        for (index, batch) in self.file_trash.undo.iter().enumerate().rev() {
                            let first = &batch.items[0].original;
                            let name = first.file_name().unwrap_or(first.as_os_str()).to_string_lossy();
                            let count = batch.items.len();
                            let label = if ja { format!("{name}（{count} 件）を元に戻す") }
                                else { format!("Undo {name} ({count} items)") };
                            if ui.button(label).on_hover_text(super::display(first)).clicked() {
                                selected = Some(index);
                                ui.close();
                            }
                        }
                    });
                });
                if let Some(index) = selected {
                    self.undo_file_trash_at(ui.ctx(), index);
                }
            }
            if self.file_trash.trash_access_denied {
                ui.small(text(ja, "macOS が復元を拒否しました。ゴミ箱と元の場所を Finder で確認してください。", "macOS denied the restore. Check the Trash and the original location in Finder."));
            }
            if let Some(notice) = &self.file_trash.notice {
                ui.label(notice);
            }
        });
        if !self.file_trash.errors.is_empty() {
            ui.collapsing(
                if ja {
                    format!("処理できなかった項目 {} 件", self.file_trash.errors.len())
                } else {
                    format!(
                        "Items that could not be processed ({})",
                        self.file_trash.errors.len()
                    )
                },
                |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(104.0)
                        .show(ui, |ui| {
                            for (path, error) in &self.file_trash.errors {
                                ui.label(format!(
                                    "{} · {}",
                                    super::display(path),
                                    super::display_error(error, ja)
                                ));
                            }
                        });
                },
            );
        }
    }

    pub(super) fn file_trash_shortcuts(&mut self, ctx: &egui::Context) {
        if self.job.is_some()
            || self.confirmation.is_some()
            || self.inspection.is_some()
            || self.show_help
            || ctx.any_popup_open()
            || ctx.memory(|memory| memory.top_modal_layer().is_some())
            || ctx.text_edit_focused()
            || !ctx.input(|input| input.focused)
        {
            return;
        }
        let row_focused = self
            .file_trash
            .focus
            .as_ref()
            .is_some_and(|(id, _)| ctx.memory(|memory| memory.focused()) == Some(*id));
        let pressed = |key| {
            ctx.input_mut(|input| {
                let mods = input.modifiers;
                mods.mac_cmd
                    && !mods.alt
                    && !mods.shift
                    && !mods.ctrl
                    && input.consume_key(egui::Modifiers::MAC_CMD, key)
            })
        };
        if self.screen == super::shell::Screen::Workspace
            && row_focused
            && self.file_trash_root().is_some()
            && pressed(egui::Key::Backspace)
        {
            self.trash_selected(ctx);
        } else if !self.file_trash.undo.is_empty() && pressed(egui::Key::Z) {
            self.undo_file_trash(ctx);
        }
    }

    pub(super) fn trash_selected(&mut self, ctx: &egui::Context) {
        let Some(root) = self.file_trash_root().map(Path::to_path_buf) else {
            return;
        };
        if self.job.is_some() || self.file_trash.selected.is_empty() {
            return;
        }
        let selected = std::mem::take(&mut self.file_trash.selected);
        #[cfg(feature = "desktop-e2e")]
        let fixture_trash = self.e2e_trash.clone();
        self.spawn(
            ctx,
            text(
                self.japanese_reasons,
                "ゴミ箱に移動中…",
                "Moving items to Trash…",
            ),
            true,
            move || {
                #[cfg(feature = "desktop-e2e")]
                if let Some(trash) = fixture_trash {
                    return Outcome::FileTrash(use_case::move_test_selection(
                        &root, selected, &trash,
                    ));
                }
                Outcome::FileTrash(move_selected(&root, selected))
            },
        );
    }

    pub(super) fn finish_file_trash(&mut self, result: MoveResult) {
        let moved = result.moved.len();
        if let Some(scan) = &self.scan {
            for item in &result.moved {
                self.file_trash.changes.item(
                    &scan.root,
                    &item.original,
                    item.is_directory(),
                    false,
                );
            }
            for (path, _) in &result.errors {
                if std::fs::symlink_metadata(path)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                {
                    self.file_trash.changes.item(&scan.root, path, true, false);
                }
            }
        }
        if moved != 0 {
            let search_rows = self
                .matches
                .iter()
                .filter(|row| {
                    result
                        .moved
                        .iter()
                        .any(|item| row.path.starts_with(&item.original))
                })
                .cloned()
                .collect();
            self.file_trash.undo.push(UndoBatch {
                items: result.moved,
                search_rows,
                search_revision: self.file_trash.search_revision,
            });
        }
        self.file_trash.notice = Some(if self.japanese_reasons {
            format!("{moved} 件をゴミ箱に移動しました")
        } else {
            format!("Moved {moved} items to Trash")
        });
        self.file_trash.errors = result.errors;
        self.file_trash.trash_access_denied = false;
    }

    fn undo_file_trash(&mut self, ctx: &egui::Context) {
        if let Some(index) = self.file_trash.undo.len().checked_sub(1) {
            self.undo_file_trash_at(ctx, index);
        }
    }

    fn undo_file_trash_at(&mut self, ctx: &egui::Context, batch_index: usize) {
        if self.job.is_some() || batch_index >= self.file_trash.undo.len() {
            return;
        }
        let mut batch = self.file_trash.undo.remove(batch_index);
        self.spawn(
            ctx,
            text(
                self.japanese_reasons,
                "ゴミ箱から元に戻しています…",
                "Restoring items from Trash…",
            ),
            true,
            move || {
                let result = use_case::restore(std::mem::take(&mut batch.items));
                batch.items = result.held;
                Outcome::FileRestore(RestoreResult {
                    batch,
                    batch_index,
                    restored: result.restored,
                    errors: result.errors,
                    trash_access_denied: result.trash_access_denied,
                })
            },
        );
    }

    pub(super) fn finish_file_restore(&mut self, mut result: RestoreResult) {
        let count = result.restored.len();
        if let Some(scan) = &self.scan {
            for item in &result.restored {
                if item.original.starts_with(&scan.root) {
                    self.file_trash.changes.item(
                        &scan.root,
                        &item.original,
                        item.is_directory(),
                        true,
                    );
                }
            }
            if self.file_trash.search_revision == result.batch.search_revision {
                result.batch.search_rows.retain(|row| {
                    if result
                        .restored
                        .iter()
                        .any(|item| row.path.starts_with(&item.original))
                    {
                        if !self.matches.iter().any(|current| current.path == row.path) {
                            self.matches.push(row.clone());
                        }
                        false
                    } else {
                        true
                    }
                });
            }
        }
        self.file_trash.trash_access_denied =
            result.trash_access_denied && !result.batch.items.is_empty();
        if !result.batch.items.is_empty() {
            self.file_trash
                .undo
                .insert(result.batch_index, result.batch);
        }
        self.file_trash.notice = Some(if self.japanese_reasons {
            format!("{count} 件を元に戻しました")
        } else {
            format!("Restored {count} items")
        });
        self.file_trash.errors = result.errors;
    }
}

#[cfg(all(test, feature = "desktop-e2e"))]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    #[test]
    fn an_unavailable_latest_item_does_not_prevent_restoring_an_older_batch() -> anyhow::Result<()>
    {
        let local = directories::BaseDirs::new().unwrap();
        let fixture = tempfile::Builder::new()
            .prefix("still-undo-test-")
            .tempdir_in(local.home_dir())?;
        let root = fixture.path().canonicalize()?;
        let trash = root.join("fixture-trash");
        fs::create_dir(&trash)?;
        let mut app = App::default();
        let older = root.join("older.txt");
        let newer = root.join("newer.txt");
        for path in [&older, &newer] {
            fs::write(path, b"test content")?;
            let selected = BTreeMap::from([(path.clone(), Selected::capture(path, false)?)]);
            let result = use_case::move_test_selection(&root, selected, &trash);
            assert!(result.errors.is_empty());
            app.finish_file_trash(result);
        }
        fs::rename(
            trash.join("newer.txt"),
            root.join("newer-in-another-location.txt"),
        )?;
        let ctx = egui::Context::default();
        fn apply_result(app: &mut App) -> anyhow::Result<()> {
            let job = app.job.take().unwrap();
            let Outcome::FileRestore(result) = job.result.recv_timeout(Duration::from_secs(5))?
            else {
                anyhow::bail!("Expected an Undo result");
            };
            app.finish_file_restore(result);
            Ok(())
        }
        app.undo_file_trash(&ctx);
        apply_result(&mut app)?;
        assert_eq!(app.file_trash.undo.len(), 2);
        assert!(!newer.exists());
        app.undo_file_trash_at(&ctx, 0);
        apply_result(&mut app)?;
        assert_eq!(fs::read(older)?, b"test content");
        assert_eq!(app.file_trash.undo[0].items[0].original, newer);
        Ok(())
    }
}
