//! Native-window test driver. This module is only built by the desktop-e2e feature.
use super::{configure_ui, egui, App};
use anyhow::{ensure, Context, Result};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy)]
struct Observation {
    frame: u64,
    rect: egui::Rect,
}

pub(super) fn track(response: &egui::Response, key: &str) {
    if response.enabled() && response.interact_rect.is_positive() {
        let sample = Observation {
            frame: response.ctx.cumulative_frame_nr(),
            rect: response.interact_rect,
        };
        response
            .ctx
            .data_mut(|data| data.insert_temp(probe(key), sample));
    }
}

fn observation(ctx: &egui::Context, key: &str, frame: u64) -> Option<egui::Rect> {
    ctx.data(|data| data.get_temp::<Observation>(probe(key)))
        .filter(|sample| sample.frame == frame)
        .map(|sample| sample.rect)
}

fn probe(key: &str) -> egui::Id {
    egui::Id::new(("macOS desktop E2E", key))
}

pub(super) enum PickerInput {
    Native,
    Fixture(Option<PathBuf>),
}

enum Step {
    Click(String, egui::Modifiers, egui::PointerButton),
    Key(egui::Key, egui::Modifiers),
    Type(String),
    See(String),
    OldFilesIdleWith(String),
    Browse(PathBuf),
    FilesMoved(bool),
    ResizeCompanion(bool),
    CompanionFirst(bool),
    FirstMoved(bool),
}

impl Step {
    fn command(key: egui::Key) -> Self {
        Self::Key(key, egui::Modifiers::MAC_CMD | egui::Modifiers::COMMAND)
    }

    fn click(key: &str) -> Self {
        Self::Click(
            key.into(),
            egui::Modifiers::NONE,
            egui::PointerButton::Primary,
        )
    }

    fn label(&self) -> String {
        match self {
            Self::Click(key, ..) | Self::See(key) => key.clone(),
            Self::OldFilesIdleWith(key) => format!("old-files idle with {key}"),
            Self::Key(key, _) => format!("press {key:?}"),
            Self::Type(_) => "type path filter".into(),
            Self::Browse(_) => "open trash fixture".into(),
            Self::FilesMoved(true) => "verify two items moved".into(),
            Self::FilesMoved(false) => "verify two items restored".into(),
            Self::ResizeCompanion(_) => "change a fixture file size".into(),
            Self::CompanionFirst(true) => "observe a change in row order".into(),
            Self::CompanionFirst(false) => "observe the original row order".into(),
            Self::FirstMoved(true) => "verify the selected file moved after reorder".into(),
            Self::FirstMoved(false) => "verify the selected file was restored after reorder".into(),
        }
    }
}

struct Replay {
    app: App,
    steps: VecDeque<Step>,
    pressed: Option<(egui::Pos2, egui::Modifiers, egui::PointerButton)>,
    trash_source: PathBuf,
    system_trash: bool,
    native_picker: bool,
    deadline: Instant,
    report: PathBuf,
    observations: Vec<String>,
}

impl Replay {
    fn file_state(&self, name: &str, moved: bool) -> bool {
        let source = self.trash_source.join(name);
        let visible = self
            .app
            .rows
            .iter()
            .any(|row| row.path.as_deref() == Some(&source));
        if moved {
            !source.exists() && self.app.file_trash.fixture_in_trash(&source) && !visible
        } else {
            fs::read(&source).is_ok_and(|bytes| bytes == name.as_bytes()) && visible
        }
    }

    fn row_position(&self, name: &str) -> Option<usize> {
        let source = self.trash_source.join(name);
        self.app
            .rows
            .iter()
            .position(|row| row.path.as_deref() == Some(&source))
    }
}

impl eframe::App for Replay {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.app.job.is_some() && self.pressed.is_none() {
            return;
        }
        if let Some(Step::Type(text)) = self.steps.front() {
            input.events.push(egui::Event::Text(text.clone()));
            self.steps.pop_front();
            return;
        }
        if let Some(Step::Key(key, modifiers)) = self.steps.front() {
            input.modifiers = *modifiers;
            input.events.push(egui::Event::Key {
                key: *key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: input.modifiers,
            });
            self.steps.pop_front();
            return;
        }
        let pointer = if let Some((position, modifiers, button)) = self.pressed.take() {
            self.steps.pop_front();
            Some((position, modifiers, button, false))
        } else if let Some(Step::Click(key, modifiers, button)) = self.steps.front() {
            observation(ctx, key, ctx.cumulative_frame_nr().saturating_sub(1)).map(|rect| {
                let position = rect.center();
                self.pressed = Some((position, *modifiers, *button));
                (position, *modifiers, *button, true)
            })
        } else {
            None
        };
        if let Some((position, modifiers, button, pressed)) = pointer {
            input.modifiers = modifiers;
            input.events.push(egui::Event::PointerMoved(position));
            input.events.push(egui::Event::PointerButton {
                pos: position,
                button,
                pressed,
                modifiers,
            });
        }
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
        let finished = match self.steps.front() {
            Some(Step::See(key)) => {
                observation(ui.ctx(), key, ui.ctx().cumulative_frame_nr()).is_some()
            }
            Some(Step::OldFilesIdleWith(key)) => {
                self.app.job.is_none()
                    && !self.app.stale_files.picker_pending()
                    && observation(ui.ctx(), key, ui.ctx().cumulative_frame_nr()).is_some()
            }
            Some(Step::Browse(root)) => {
                self.app.start_browse_scan(ui.ctx(), root.clone());
                true
            }
            Some(Step::FilesMoved(moved)) => {
                self.app.job.is_none()
                    && ["checkbox-one.bin", "checkbox-two.bin"]
                        .iter()
                        .all(|name| self.file_state(name, *moved))
                    && fs::read(self.trash_source.join("untouched.bin"))
                        .is_ok_and(|bytes| bytes == b"untouched")
            }
            Some(Step::ResizeCompanion(grow)) => {
                let contents = if *grow {
                    vec![0x6c; 32 * 1024]
                } else {
                    b"checkbox-two.bin".to_vec()
                };
                fs::write(self.trash_source.join("checkbox-two.bin"), contents).is_ok()
            }
            Some(Step::CompanionFirst(expected)) => {
                self.app.job.is_none()
                    && self
                        .row_position("checkbox-one.bin")
                        .zip(self.row_position("checkbox-two.bin"))
                        .is_some_and(|(first, companion)| (companion < first) == *expected)
            }
            Some(Step::FirstMoved(moved)) => {
                self.app.job.is_none()
                    && self.file_state("checkbox-one.bin", *moved)
                    && fs::read(self.trash_source.join("checkbox-two.bin"))
                        .is_ok_and(|bytes| bytes == vec![0x6c; 32 * 1024])
            }
            _ => false,
        };
        if finished {
            let observed = self.steps.pop_front().unwrap().label();
            eprintln!("Observed: {observed}");
            self.observations.push(observed);
        }
        let complete = self.steps.is_empty();
        if complete || Instant::now() >= self.deadline {
            let pending = self.steps.front().map(Step::label);
            let result = serde_json::json!({
                "passed": complete,
                "trash_backend": if self.system_trash { "macOS Trash" } else { "fixture" },
                "folder_picker": if self.native_picker { "macOS" } else { "fixture" },
                "observed": self.observations,
                "waiting_for": pending,
            });
            if let Ok(report) = serde_json::to_vec_pretty(&result) {
                use std::io::Write;
                if let Err(error) =
                    fs::File::create_new(&self.report).and_then(|mut file| file.write_all(&report))
                {
                    eprintln!("Could not save E2E report: {error}");
                }
            }
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

pub(crate) fn run(
    root: &Path,
    report: &Path,
    system_trash: bool,
    native_picker: bool,
) -> Result<()> {
    let root = root.canonicalize()?;
    ensure!(
        root.file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| name.starts_with("still-desktop-e2e-")),
        "Expected a dedicated Still E2E folder"
    );
    ensure!(
        report == root.join("result.json"),
        "Expected result.json inside the E2E folder"
    );
    let fixture = root.join("fixtures");
    fs::create_dir(&fixture)?;
    let old_file = fixture.join("old-modification.bin");
    let old = fs::File::create_new(&old_file)?;
    old.set_len(128 * 1024 * 1024)?;
    let now = SystemTime::now();
    old.set_times(
        fs::FileTimes::new()
            .set_modified(now - Duration::from_secs(180 * 86_400))
            .set_accessed(now),
    )?;
    fs::File::create_new(fixture.join("recent.bin"))?.set_len(128 * 1024 * 1024)?;
    let trash_source = root.join("file-list");
    let trash_destination = root.join("fixture-trash");
    fs::create_dir(&trash_source)?;
    fs::create_dir(&trash_destination)?;
    fs::write(trash_source.join("checkbox-one.bin"), b"checkbox-one.bin")?;
    fs::write(trash_source.join("checkbox-two.bin"), b"checkbox-two.bin")?;
    fs::write(trash_source.join("untouched.bin"), b"untouched")?;
    let folder = trash_source.join("example-folder");
    fs::create_dir(&folder)?;
    let child = folder.join("inside.bin");
    fs::write(&child, b"example")?;
    let first = super::display(&trash_source.join("checkbox-one.bin"));
    let second = super::display(&trash_source.join("checkbox-two.bin"));
    let report = report.to_owned();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1240.0, 800.0]),
        persist_window: false,
        ..Default::default()
    };
    let step = Step::click;
    let steps = VecDeque::from([
        step("old-files"),
        step("choose-folder"),
        Step::See(format!("old-files-folder:{}", super::display(&fixture))),
        Step::OldFilesIdleWith("empty-result".into()),
        step("search-conditions"),
        step("modified-only"),
        Step::OldFilesIdleWith("conditions-changed".into()),
        step("scan"),
        Step::See(super::display(&old_file)),
        step("choose-folder"),
        Step::OldFilesIdleWith(super::display(&old_file)),
        step("old-files-filter"),
        Step::Type("does-not-match".into()),
        Step::See("filter-empty".into()),
        step("clear-filter"),
        Step::See(super::display(&old_file)),
        step("choose-folder"),
        Step::See("scan-error".into()),
        Step::Browse(trash_source.clone()),
        step("allow-trash"),
        step(&super::display(&folder)),
        Step::Key(egui::Key::Enter, egui::Modifiers::NONE),
        Step::See(super::display(&child)),
        Step::Browse(trash_source.clone()),
        step(&first),
        Step::ResizeCompanion(true),
        Step::CompanionFirst(true),
        Step::command(egui::Key::Backspace),
        Step::FirstMoved(true),
        Step::command(egui::Key::Z),
        Step::FirstMoved(false),
        Step::ResizeCompanion(false),
        Step::CompanionFirst(false),
        step(&first),
        Step::Click(
            second.clone(),
            egui::Modifiers::MAC_CMD | egui::Modifiers::COMMAND,
            egui::PointerButton::Primary,
        ),
        Step::command(egui::Key::Backspace),
        Step::FilesMoved(true),
        Step::command(egui::Key::Z),
        Step::FilesMoved(false),
        step(&first),
        Step::Click(
            second.clone(),
            egui::Modifiers::SHIFT,
            egui::PointerButton::Primary,
        ),
        Step::Click(
            second,
            egui::Modifiers::NONE,
            egui::PointerButton::Secondary,
        ),
        step("context-move-to-trash"),
        Step::FilesMoved(true),
        step("overview"),
        step("undo-file-trash"),
        Step::FilesMoved(false),
        step("workspace"),
        Step::See(first),
    ]);
    eframe::run_native(
        "Still Desktop E2E",
        options,
        Box::new(move |creation| {
            configure_ui(&creation.egui_ctx);
            Ok(Box::new(Replay {
                app: App {
                    e2e_folders: VecDeque::from([
                        if native_picker {
                            PickerInput::Native
                        } else {
                            PickerInput::Fixture(Some(fixture))
                        },
                        if native_picker {
                            PickerInput::Native
                        } else {
                            PickerInput::Fixture(None)
                        },
                        PickerInput::Fixture(Some(root.join("folder-removed-before-scan"))),
                    ]),
                    e2e_picker_start: native_picker.then_some(root),
                    e2e_delay_reconcile: true,
                    japanese_reasons: true,
                    e2e_trash: (!system_trash).then_some(trash_destination),
                    ..App::default()
                },
                steps,
                trash_source,
                system_trash,
                native_picker,
                pressed: None,
                deadline: Instant::now()
                    + Duration::from_secs(if native_picker { 180 } else { 35 }),
                report,
                observations: Vec::new(),
            }))
        }),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
    .context("Could not run the native Still window")
}
