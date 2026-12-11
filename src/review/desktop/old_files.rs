use super::*;

#[cfg(target_os = "macos")]
type FolderPicker = std::pin::Pin<Box<dyn std::future::Future<Output = Option<rfd::FileHandle>>>>;

#[cfg(target_os = "macos")]
struct PickerWake(egui::Context);

#[cfg(target_os = "macos")]
impl std::task::Wake for PickerWake {
    fn wake(self: Arc<Self>) {
        self.0.request_repaint();
    }
}

pub(super) struct Panel {
    sort: crate::cli::StaleSort,
    root: Option<PathBuf>,
    days: u16,
    mib: u64,
    pub(super) include_outputs: bool,
    age_basis: stale::AgeBasis,
    query: String,
    report: Option<stale::Report>,
    error: String,
    conditions_changed: bool,
    #[cfg(target_os = "macos")]
    picker: Option<FolderPicker>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            sort: crate::cli::StaleSort::Size,
            root: None,
            days: 90,
            mib: 100,
            include_outputs: true,
            age_basis: stale::AgeBasis::LatestActivity,
            query: String::new(),
            report: None,
            error: String::new(),
            conditions_changed: false,
            #[cfg(target_os = "macos")]
            picker: None,
        }
    }
}

impl App {
    pub(super) fn stale_dialog(
        &mut self,
        ctx: &egui::Context,
        page: Option<&mut egui::Ui>,
        #[cfg(target_os = "macos")] frame: &eframe::Frame,
    ) {
        let mut start = false;
        #[cfg(target_os = "macos")]
        let mut check_path = None;
        let mut close = false;
        let as_page = page.is_some();
        let busy = self.job.is_some();
        #[cfg(target_os = "macos")]
        let busy = busy || self.stale_files.picker_pending();
        let state = &mut self.stale_files;
        #[cfg(all(target_os = "macos", feature = "desktop-e2e"))]
        let (test_folders, test_start) = (&mut self.e2e_folders, &mut self.e2e_picker_start);
        let render = |ui: &mut egui::Ui| {
            if !as_page {
                ui.set_width((ctx.content_rect().width() - 80.0).clamp(590.0, 920.0));
            }
            ui.heading(text(
                self.japanese_reasons,
                "古いファイルを探す",
                "Find old files",
            ));
            ui.label(text(
                self.japanese_reasons,
                "ホーム内の古い大容量ファイルを読み取り専用で探します。使用中かどうかは確認しません。",
                "Find old large files in your home folder with a read-only scan. Open processes are not checked.",
            ));
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if track(
                        ui.button(text(
                            self.japanese_reasons,
                            "フォルダを選ぶ…",
                            "Choose folder…",
                        )),
                        "choose-folder",
                    )
                    .clicked()
                    {
                        let initial_folder = state.root.clone().or_else(|| {
                            directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_owned())
                        });
                        #[cfg(all(target_os = "macos", feature = "desktop-e2e"))]
                        let initial_folder = test_start.take().or(initial_folder);
                        #[cfg(all(target_os = "macos", feature = "desktop-e2e"))]
                        let choice = test_folders
                            .pop_front()
                            .unwrap_or(native_e2e::PickerInput::Native);
                        #[cfg(all(target_os = "macos", feature = "desktop-e2e"))]
                        match choice {
                            native_e2e::PickerInput::Native => {
                                state.open_picker(frame, initial_folder)
                            }
                            native_e2e::PickerInput::Fixture(path) => {
                                start = state.accept_folder(path)
                            }
                        }
                        #[cfg(all(target_os = "macos", not(feature = "desktop-e2e")))]
                        state.open_picker(frame, initial_folder);
                        #[cfg(not(target_os = "macos"))]
                        {
                            let mut picker = rfd::FileDialog::new();
                            if let Some(root) = initial_folder {
                                picker = picker.set_directory(root);
                            }
                            start = state.accept_folder(picker.pick_folder());
                        }
                    }
                    let scan_caption = if state.conditions_changed {
                        text(self.japanese_reasons, "条件を適用", "Apply conditions")
                    } else if state.root.is_some() {
                        text(self.japanese_reasons, "再検索", "Search again")
                    } else {
                        text(self.japanese_reasons, "ホームを調べる", "Search Home")
                    };
                    start |= track(ui.button(scan_caption), "scan").clicked();
                    if state.root.is_some()
                        && track(
                            ui.button(text(self.japanese_reasons, "ホーム全体に戻す", "Use home")),
                            "use-home",
                        )
                        .clicked()
                    {
                        state.root = None;
                        state.clear_result();
                    }
                });
                let folder = state.root.as_deref().map_or_else(
                    || text(self.japanese_reasons, "ホーム（~）", "Home (~)").into(),
                    display,
                );
                track(ui.label(&folder), &format!("old-files-folder:{folder}"));
                state.render_conditions(ui, self.japanese_reasons);
                if state.conditions_changed {
                    track(
                        ui.small(text(
                            self.japanese_reasons,
                            "変更した条件で探すには「条件を適用」を押してください。",
                            "Apply conditions to search with your changes.",
                        )),
                        "conditions-changed",
                    );
                }
                if state.report.is_some() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(text(self.japanese_reasons, "並べ替え", "Sort by"));
                        use crate::cli::StaleSort;
                        for (order, label) in [
                            (
                                StaleSort::Size,
                                text(self.japanese_reasons, "容量が大きい順", "Largest"),
                            ),
                            (
                                StaleSort::Modified,
                                text(self.japanese_reasons, "更新日が古い順", "Oldest modified"),
                            ),
                            (
                                StaleSort::Created,
                                text(self.japanese_reasons, "作成日が古い順", "Oldest created"),
                            ),
                        ] {
                            if ui.selectable_value(&mut state.sort, order, label).changed() {
                                if let Some(report) = &mut state.report {
                                    report.set_order(order);
                                }
                            }
                        }
                    });
                }
            });
            if busy && !as_page {
                ui.spinner();
            }
            if !state.error.is_empty() {
                track(ui.label(&state.error), "scan-error");
            }
            if let Some(report) = &state.report {
                ui.label(if self.japanese_reasons {
                    format!(
                        "該当 {} 件 · 日時不明で除外 {} 件 · 読み取り不可 {} 件",
                        report.candidates.len() + report.omitted,
                        report.unknown_age,
                        report.skipped
                    )
                } else {
                    format!(
                        "{} matches · {} with unknown dates excluded · {} unread entries",
                        report.candidates.len() + report.omitted,
                        report.unknown_age,
                        report.skipped
                    )
                });
                if report.candidates.is_empty() {
                    track(ui.label(if self.japanese_reasons {
                        format!("条件に合うファイルはありません。確認 {} 件 · 容量未満 {} 件 · 日数未満 {} 件。最小容量を 0 にするか、更新日だけで探せます。", report.checked, report.below_minimum, report.too_recent)
                    } else {
                        format!("No files match. Checked {} · below minimum size {} · too recent {}. Try a minimum size of 0 or Modified date only.", report.checked, report.below_minimum, report.too_recent)
                    }), "empty-result");
                }
                if report.omitted > 0 {
                    ui.label(text(
                        self.japanese_reasons,
                        "選んだ順序の上位100件を表示しています。",
                        "Showing the first 100 matches in the selected order.",
                    ));
                }
                if !report.candidates.is_empty() {
                    ui.horizontal(|ui| {
                        track(
                            ui.add(controls::field(ui, &mut state.query).hint_text(text(
                                self.japanese_reasons,
                                "パスで絞り込む",
                                "Filter results by path",
                            ))),
                            "old-files-filter",
                        );
                        if !state.query.is_empty()
                            && track(
                                ui.button(text(
                                    self.japanese_reasons,
                                    "絞り込みを解除",
                                    "Clear filter",
                                )),
                                "clear-filter",
                            )
                            .clicked()
                        {
                            state.query.clear();
                        }
                    });
                    let query = state.query.trim().to_lowercase();
                    let mut shown = report
                        .candidates
                        .iter()
                        .filter(|row| query.is_empty() || row.path.to_lowercase().contains(&query))
                        .peekable();
                    if shown.peek().is_none() {
                        track(
                            ui.label(text(
                                self.japanese_reasons,
                                "絞り込みに一致するファイルはありません。",
                                "No files match the path filter.",
                            )),
                            "filter-empty",
                        );
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("personal-file-results")
                        .max_height((ui.available_height() - 46.0).max(120.0))
                        .show(ui, |ui| {
                            for row in shown {
                                let name = Path::new(&row.path)
                                    .file_name()
                                    .and_then(|name| name.to_str())
                                    .unwrap_or(&row.path);
                                let title = format!(
                                    "{}  ·  {}  ·  {}",
                                    name,
                                    bytes(row.logical_bytes),
                                    modified_caption(row.modified_at, self.japanese_reasons),
                                );
                                let response = egui::CollapsingHeader::new(title)
                                    .id_salt(&row.path)
                                    .show(ui, |ui| {
                                        ui.label(&row.path);
                                        ui.small(format!(
                                            "{} {}   {} {}   {} {}",
                                            text(self.japanese_reasons, "更新", "Modified"),
                                            stale::date(row.modified_at),
                                            text(self.japanese_reasons, "作成", "Created"),
                                            stale::date(row.created_at),
                                            text(self.japanese_reasons, "アクセス", "Accessed"),
                                            stale::date(row.accessed_at)
                                        ));
                                        ui.small(match row.open_state {
                                            "currently_open" => text(
                                                self.japanese_reasons,
                                                "使用中",
                                                "Open in a process",
                                            ),
                                            "not_seen_open" => text(
                                                self.japanese_reasons,
                                                "使用中のプロセスは見つかりません",
                                                "No open process found",
                                            ),
                                            "unknown" => text(
                                                self.japanese_reasons,
                                                "使用状況を確認できません",
                                                "Could not check open processes",
                                            ),
                                            _ => text(
                                                self.japanese_reasons,
                                                "使用状況は未確認",
                                                "Open processes unchecked",
                                            ),
                                        });
                                        ui.horizontal(|ui| {
                                            #[cfg(target_os = "macos")]
                                            if ui
                                                .button(text(
                                                    self.japanese_reasons,
                                                    "Finder で表示",
                                                    "Show in Finder",
                                                ))
                                                .clicked()
                                            {
                                                if let Err(err) = open_in_finder(&row.native_path) {
                                                    state.error =
                                                        display_error(&err, self.japanese_reasons);
                                                }
                                            }
                                            if ui
                                                .button(text(
                                                    self.japanese_reasons,
                                                    "パスをコピー",
                                                    "Copy path",
                                                ))
                                                .clicked()
                                            {
                                                ctx.copy_text(row.path.clone());
                                            }
                                        });
                                    })
                                    .header_response
                                    .on_hover_text(&row.path);
                                let response = track(response, &row.path);
                                #[cfg(target_os = "macos")]
                                if let Some(action) = item_menu::show(
                                    &response,
                                    self.japanese_reasons,
                                    true,
                                    false,
                                    busy,
                                ) {
                                    match action {
                                        item_menu::Action::Finder => {
                                            if let Err(error) = item_menu::reveal(&row.native_path)
                                            {
                                                state.error =
                                                    display_error(&error, self.japanese_reasons);
                                            }
                                        }
                                        item_menu::Action::Check => {
                                            check_path = Some(row.native_path.clone())
                                        }
                                        item_menu::Action::Remove => {}
                                    }
                                }
                                #[cfg(not(target_os = "macos"))]
                                let _ = response;
                            }
                        });
                }
            }
            ui.label(text(
                self.japanese_reasons,
                "アクセス日時だけでは未使用と断定できません。ファイルの場所を開くかパスをコピーして、内容と用途を確認できます。",
                "Access dates can be incomplete. Locate the file or copy its path to check its contents and purpose.",
            ));
            if !as_page {
                close = ui
                    .button(text(self.japanese_reasons, "閉じる", "Close"))
                    .clicked();
            }
        };
        let should_close = if let Some(ui) = page {
            egui::Frame::NONE.show(ui, render);
            false
        } else {
            egui::Modal::new(egui::Id::new("old-files"))
                .show(ctx, render)
                .should_close()
        };
        if close || should_close {
            self.show_stale_files = false;
        }
        if start {
            self.start_stale_scan(ctx);
        }
        #[cfg(target_os = "macos")]
        if let Some(path) = check_path {
            self.inspect_path_status(ctx, path, String::new());
        }
    }

    fn start_stale_scan(&mut self, ctx: &egui::Context) {
        let state = &mut self.stale_files;
        let (root, days, mib, sort, include_outputs, basis) = (
            state.root.clone(),
            state.days,
            state.mib,
            state.sort,
            state.include_outputs,
            state.age_basis,
        );
        state.clear_result();
        self.spawn(
            ctx,
            text(
                self.japanese_reasons,
                "古いファイルを検索中…",
                "Looking for old files…",
            ),
            false,
            move || {
                Outcome::Stale(stale::scan_personal(
                    root.as_deref(),
                    days,
                    mib,
                    sort,
                    include_outputs,
                    basis,
                ))
            },
        );
    }

    #[cfg(target_os = "macos")]
    pub(super) fn poll_stale_picker(&mut self, ctx: &egui::Context) {
        if self.job.is_some() {
            return;
        }
        if let std::task::Poll::Ready(path) = self.stale_files.poll_picker(ctx) {
            if self.stale_files.accept_folder(path) {
                self.start_stale_scan(ctx);
            }
        }
    }
}

impl Panel {
    fn render_conditions(&mut self, ui: &mut egui::Ui, ja: bool) {
        let conditions = egui::CollapsingHeader::new(text(ja, "検索条件", "Search conditions"))
            .id_salt("old-files-conditions")
            .show(ui, |ui| {
                if ui
                    .checkbox(
                        &mut self.include_outputs,
                        text(
                            ja,
                            "開発プロジェクトの生成物を含める",
                            "Include project build output",
                        ),
                    )
                    .changed()
                {
                    self.change_conditions();
                }
                ui.small(text(
                    ja,
                    "隠し項目、Library、node_modules は常に対象外です。",
                    "Hidden items, Library, and node_modules are always excluded.",
                ));
                ui.horizontal(|ui| {
                    let mut basis = self.age_basis;
                    ui.selectable_value(&mut basis, stale::AgeBasis::LatestActivity, text(ja, "最後の活動", "Last activity"));
                    track(ui.selectable_value(&mut basis, stale::AgeBasis::Modified, text(ja, "更新日だけ", "Modified date only")), "modified-only");
                    if basis != self.age_basis {
                        self.age_basis = basis;
                        self.change_conditions();
                    }
                });
                ui.small(match self.age_basis {
                    stale::AgeBasis::LatestActivity => text(ja, "更新・アクセス・作成のうち最も新しい日時で判定します。コピー直後のファイルは最近の活動に含まれます。", "Uses the latest of modification, access, and creation. Recently copied files can count as recent activity."),
                    stale::AgeBasis::Modified => text(ja, "更新日だけで判定します。最近開いたファイルも結果に含まれることがあります。", "Uses only modification time. Recently opened files can still match."),
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(text(
                        ja,
                        "経過日数",
                        "Minimum age (days):",
                    ));
                    let age_changed = ui.add(egui::DragValue::new(&mut self.days).range(1..=3650)).changed();
                    ui.label(text(
                        ja,
                        "最小容量（MiB）",
                        "Minimum size (MiB):",
                    ));
                    let size_changed = ui.add(egui::DragValue::new(&mut self.mib).range(0..=1_000_000)).changed();
                    if age_changed || size_changed { self.change_conditions(); }
                });
            });
        track(conditions.header_response, "search-conditions");
    }

    fn accept_folder(&mut self, folder: Option<PathBuf>) -> bool {
        if let Some(folder) = folder {
            self.root = Some(folder);
            true
        } else {
            false
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn picker_pending(&self) -> bool {
        self.picker.is_some()
    }

    #[cfg(target_os = "macos")]
    fn open_picker(&mut self, parent: &eframe::Frame, initial_folder: Option<PathBuf>) {
        let mut dialog = rfd::AsyncFileDialog::new().set_parent(parent);
        if let Some(folder) = initial_folder {
            dialog = dialog.set_directory(folder);
        }
        self.picker = Some(Box::pin(dialog.pick_folder()));
    }

    #[cfg(target_os = "macos")]
    fn poll_picker(&mut self, ctx: &egui::Context) -> std::task::Poll<Option<PathBuf>> {
        use std::task::{Context, Poll, Waker};
        let Some(picker) = self.picker.as_mut() else {
            return Poll::Pending;
        };
        let waker = Waker::from(Arc::new(PickerWake(ctx.clone())));
        match picker.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(folder) => {
                self.picker = None;
                Poll::Ready(folder.map(|file| file.path().to_owned()))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    pub(super) fn finish(&mut self, result: Result<stale::Report>, ja: bool) {
        match result {
            Ok(report) => self.report = Some(report),
            Err(error) => {
                self.error = format!(
                    "{} · {error:#}",
                    text(
                        ja,
                        "古いファイルの検索に失敗しました",
                        "Could not search for old files"
                    )
                );
            }
        }
    }

    fn clear_result(&mut self) {
        self.report = None;
        self.error.clear();
        self.query.clear();
        self.conditions_changed = false;
    }

    fn change_conditions(&mut self) {
        self.clear_result();
        self.conditions_changed = true;
    }
}

fn track(response: egui::Response, name: &str) -> egui::Response {
    #[cfg(all(target_os = "macos", feature = "desktop-e2e"))]
    super::native_e2e::track(&response, name);
    #[cfg(not(all(target_os = "macos", feature = "desktop-e2e")))]
    let _ = name;
    response
}
