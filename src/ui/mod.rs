pub mod harbor;

use crate::alerts::AlertEngine;
use crate::tray::TrayController;
use disk_monitor::config::{
    AppConfig, ConfigFingerprint, ConfigUpdateError, Note, NoteKind, NoteSubject, WatchKind, WatchTarget,
    config_path, default_watch_targets,
};
use disk_monitor::scanner::{
    DiskReport, ScanIssue, ScanSnapshot, Severity, TargetReport, display_path, format_bytes,
};
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Sizable as _, TitleBar,
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::{Dialog, DialogFooter},
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    scroll::ScrollableElement as _,
    switch::Switch,
    tab::{Tab, TabBar},
    Selectable as _,
    v_flex, window_border,
};
use gpui_kit::{
    Focusable as _,
    AnyElement, App, Context, Div, Entity, FontWeight, IntoElement, Render, SharedString, Window,
    div, prelude::*, px, relative,
};
use harbor::*;
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};


/// Shared application state accessed by both the background scanner thread and GPUI views.
pub struct SharedMonitor {
    pub config: AppConfig,
    pub snapshot: Option<ScanSnapshot>,
    pub scanning: bool,
    /// When the scan in progress started (None when idle).
    pub scan_started_at: Option<std::time::Instant>,
    pub alerts: AlertEngine,
    pub status_message: Option<String>,
    pub tray: Option<Arc<TrayController>>,
    pub scan_trigger: Sender<()>,
    pub generation: Arc<AtomicU64>,
    /// Version of `config.toml` that `config` was last loaded from or saved to.
    pub config_fingerprint: Option<ConfigFingerprint>,
    /// Demo mode: made-up data, and config changes stay in memory.
    pub demo: bool,
}

/// Initial tab and expanded rows, from `--tab` and `--expand`.
#[derive(Clone, Default)]
struct InitialView {
    tab: Option<ActiveTab>,
    expand: Vec<String>,
    compose: Option<String>,
}

static INITIAL_VIEW: std::sync::OnceLock<InitialView> = std::sync::OnceLock::new();

/// `target-id` or `disk:<mount>` to a note subject.
fn parse_subject_ref(raw: &str) -> NoteSubject {
    match raw.strip_prefix("disk:") {
        Some(mount) => NoteSubject::disk(mount),
        None => NoteSubject::target(raw),
    }
}

/// Set the first window's tab, expanded rows (`target-id` or `disk:<mount>`), and a row
/// whose add-note form starts open.
pub fn set_initial_view(tab: Option<&str>, expand: Option<&str>, compose: Option<&str>) {
    let tab = tab.and_then(|t| match t.to_ascii_lowercase().as_str() {
        "overview" => Some(ActiveTab::Overview),
        "targets" => Some(ActiveTab::Targets),
        "alerts" => Some(ActiveTab::Alerts),
        "settings" => Some(ActiveTab::Settings),
        _ => None,
    });
    let expand = expand
        .map(|e| {
            e.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let _ = INITIAL_VIEW.set(InitialView {
        tab,
        expand,
        compose: compose.map(str::to_string),
    });
}

impl SharedMonitor {
    pub fn trigger_scan(&self) {
        let _ = self.scan_trigger.send(());
    }

    pub fn bump(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Apply a settings change from the window and save it.
    ///
    /// Under the config file lock, the change is applied on top of the file as it is on disk
    /// now, so an edit by the CLI or an agent is never written over. If the file cannot be
    /// read or parsed, nothing is saved and the window shows the error.
    pub fn apply_config_change(&mut self, f: impl FnOnce(&mut AppConfig)) -> bool {
        if self.demo {
            f(&mut self.config);
            self.bump();
            return true;
        }
        self.apply_config_change_at(&config_path(), f)
    }

    fn apply_config_change_at(
        &mut self,
        path: &std::path::Path,
        f: impl FnOnce(&mut AppConfig),
    ) -> bool {
        // No file: build on the settings in memory and create it.
        let in_memory = self.config.clone();
        let saved = match disk_monitor::config::update_config_at(path, || in_memory, f) {
            Ok(update) => {
                self.config = update.config;
                self.config_fingerprint = update.fingerprint;
                self.status_message = None;
                true
            }
            Err(ConfigUpdateError::Load(err)) => {
                self.status_message =
                    Some(format!("Change not saved. Fix config.toml first: {err}"));
                self.bump();
                return false;
            }
            Err(ConfigUpdateError::Save { config, error }) => {
                self.config = config;
                self.config_fingerprint = ConfigFingerprint::of(path);
                self.status_message = Some(format!("Config save failed: {error}"));
                false
            }
        };
        self.bump();
        saved
    }

    /// Reload `config.toml` if another process (the CLI, an agent) changed it since it was
    /// last loaded or saved here. Returns true if the in-memory config was replaced.
    ///
    /// A file that cannot be read or parsed keeps the current settings and shows the error in
    /// the window. A deleted file keeps the current settings.
    pub fn reload_config_if_changed(&mut self) -> bool {
        if self.demo {
            return false;
        }
        self.reload_config_from_if_changed(&config_path())
    }

    fn reload_config_from_if_changed(&mut self, path: &std::path::Path) -> bool {
        let current = ConfigFingerprint::of(path);
        if current == self.config_fingerprint {
            return false;
        }
        self.config_fingerprint = current;
        match AppConfig::try_load_existing_from(path) {
            Ok(Some(cfg)) => {
                self.config = cfg;
                self.status_message = None;
                self.bump();
                true
            }
            Ok(None) => false,
            Err(err) => {
                self.status_message = Some(format!("Config not reloaded: {err}"));
                self.bump();
                false
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Overview,
    Targets,
    Alerts,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NewTargetMode {
    Path,
    ProjectPattern,
}

/// The note being added or edited in the window.
struct NoteForm {
    subject: NoteSubject,
    /// Id of the note being edited; `None` adds a new note.
    editing: Option<String>,
    kind: NoteKind,
    pinned: bool,
    error: Option<String>,
    /// The dialog asks "Delete this note?" in place of its normal buttons.
    confirm_delete: bool,
}

pub struct DiskMonitorView {
    shared: Arc<Mutex<SharedMonitor>>,
    tab: ActiveTab,
    expanded_targets: HashSet<String>,
    expanded_disks: HashSet<String>,
    note_form: Option<NoteForm>,
    note_title_input: Entity<InputState>,
    note_body_input: Entity<TextareaState>,
    root_input: Entity<InputState>,
    target_name_input: Entity<InputState>,
    target_value_input: Entity<InputState>,
    new_target_mode: NewTargetMode,
    new_target_threshold_gb: f64,
    form_feedback: Option<String>,
}

impl DiskMonitorView {
    pub fn new(
        shared: Arc<Mutex<SharedMonitor>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let root_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("~/Projects or /path/to/code"));
        let target_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Label (e.g. Zig Cache)"));
        let target_value_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Path (~/.cache/zig) or dir name")
        });

        let note_title_input = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let note_body_input = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder("Details (optional). Markdown is fine.")
        });

        let initial = INITIAL_VIEW.get().cloned().unwrap_or_default();
        let mut expanded_targets = HashSet::new();
        let mut expanded_disks = HashSet::new();
        for id in initial.expand.iter().cloned().chain(initial.compose.clone()) {
            match id.strip_prefix("disk:") {
                Some(mount) => expanded_disks.insert(mount.to_string()),
                None => expanded_targets.insert(id),
            };
        }

        let view = Self {
            shared,
            tab: initial.tab.unwrap_or(ActiveTab::Overview),
            expanded_targets,
            expanded_disks,
            note_form: None,
            note_title_input,
            note_body_input,
            root_input,
            target_name_input,
            target_value_input,
            new_target_mode: NewTargetMode::Path,
            new_target_threshold_gb: 2.0,
            form_feedback: None,
        };
        if let Some(subject) = initial.compose.as_deref().map(parse_subject_ref) {
            let demo = view.shared.lock().map(|g| g.demo).unwrap_or(false);
            if demo {
                view.note_title_input.update(cx, |inp, cx| {
                    inp.set_value("Studio SSD holds the active video projects", window, cx)
                });
                view.note_body_input.update(cx, |inp, cx| {
                    inp.set_value(
                        "Renders and proxies live here. Move finished projects to Archive.",
                        window,
                        cx,
                    )
                });
            }
            cx.defer_in(window, move |this, window, cx| {
                let title = this.note_title_input.read(cx).value().to_string();
                let body = this.note_body_input.read(cx).value().to_string();
                this.open_note_form(subject, None, window, cx);
                this.note_title_input
                    .update(cx, |inp, cx| inp.set_value(title, window, cx));
                this.note_body_input
                    .update(cx, |inp, cx| inp.set_value(body, window, cx));
                if let Some(form) = this.note_form.as_mut() {
                    form.kind = NoteKind::Procedure;
                }
            });
        }
        view
    }

    fn mutate_config<F>(&mut self, cx: &mut Context<Self>, trigger_rescan: bool, f: F)
    where
        F: FnOnce(&mut AppConfig),
    {
        if let Ok(mut guard) = self.shared.lock() {
            if guard.apply_config_change(f) && trigger_rescan {
                guard.trigger_scan();
            }
        }
        cx.notify();
    }

    /// Open the note dialog: edit `note`, or add a new note to `subject` when it is `None`.
    fn open_note_form(
        &mut self,
        subject: NoteSubject,
        note: Option<Note>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, body) = note
            .as_ref()
            .map(|n| (n.title.clone(), n.body.clone()))
            .unwrap_or_default();
        self.note_title_input
            .update(cx, |inp, cx| inp.set_value(title, window, cx));
        self.note_body_input
            .update(cx, |inp, cx| inp.set_value(body, window, cx));
        self.note_form = Some(NoteForm {
            subject,
            kind: note.as_ref().map(|n| n.kind).unwrap_or(NoteKind::Decision),
            pinned: note.as_ref().is_some_and(|n| n.pinned),
            editing: note.map(|n| n.id),
            error: None,
            confirm_delete: false,
        });

        // The builder runs again on each render of the dialog layer; it reads the form
        // from this view, so the dialog always shows the current state.
        let view = cx.entity().downgrade();
        let title_input = self.note_title_input.clone();
        let focus_once = Rc::new(Cell::new(true));
        window.open_dialog(cx, move |dialog, window, cx| {
            if focus_once.replace(false) {
                title_input.focus_handle(cx).focus(window, cx);
            }
            match view.upgrade() {
                Some(view) => view.update(cx, |this, cx| this.note_dialog(dialog, window, cx)),
                None => dialog,
            }
        });
        cx.notify();
    }

    fn note_dialog(&mut self, dialog: Dialog, _window: &mut Window, cx: &mut Context<Self>) -> Dialog {
        let Some(form) = self.note_form.as_ref() else {
            return dialog;
        };
        let editing = form.editing.is_some();
        let confirm_delete = form.confirm_delete;
        let view = cx.entity().downgrade();
        let ok_view = view.clone();
        let cancel_view = view.clone();

        let footer = if confirm_delete {
            DialogFooter::new()
                .child(
                    div()
                        .flex_1()
                        .text_size(px(TEXT_MD))
                        .text_color(c(TEXT_2))
                        .child("Delete this note?"),
                )
                .child(
                    Button::new("note-keep")
                        .small()
                        .ghost()
                        .label("Keep")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_confirm_delete(false, window, cx);
                        })),
                )
                .child(
                    Button::new("note-delete-confirm")
                        .small()
                        .danger()
                        .label("Delete")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.delete_note_form(window, cx);
                        })),
                )
        } else {
            DialogFooter::new()
                .when(editing, |f| {
                    f.child(
                        Button::new("note-delete")
                            .small()
                            .ghost()
                            .label("Delete")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_confirm_delete(true, window, cx);
                            })),
                    )
                })
                .child(div().flex_1())
                .child(
                    Button::new("note-cancel")
                        .small()
                        .ghost()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_note_form(window, cx);
                        })),
                )
                .child(
                    Button::new("note-save")
                        .small()
                        .primary()
                        .label(if editing { "Save" } else { "Add" })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_note_form(window, cx);
                        })),
                )
        };

        dialog
            .title(if editing { "Edit note" } else { "Add note" })
            .w(px(480.0))
            // Enter (and Ctrl+Enter in the text) saves, or deletes while the delete
            // question shows. The handlers close the dialog themselves.
            .on_ok(move |_, window, cx| {
                if let Some(view) = ok_view.upgrade() {
                    view.update(cx, |this, cx| {
                        if this.note_form.as_ref().is_some_and(|f| f.confirm_delete) {
                            this.delete_note_form(window, cx);
                        } else {
                            this.save_note_form(window, cx);
                        }
                    });
                }
                false
            })
            // Esc backs out of the delete question first, then closes.
            .on_cancel(move |_, window, cx| {
                let Some(view) = cancel_view.upgrade() else {
                    return true;
                };
                view.update(cx, |this, cx| {
                    if this.note_form.as_ref().is_some_and(|f| f.confirm_delete) {
                        this.set_confirm_delete(false, window, cx);
                        false
                    } else {
                        this.note_form = None;
                        cx.notify();
                        true
                    }
                })
            })
            .on_close(move |_, _, cx| {
                if let Some(view) = view.upgrade() {
                    view.update(cx, |this, cx| {
                        this.note_form = None;
                        cx.notify();
                    });
                }
            })
            .child(self.note_dialog_body(cx))
            .footer(footer)
    }

    fn note_dialog_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = self.note_form.as_ref() else {
            return div().into_any_element();
        };
        v_flex()
            .gap(px(GAP_LG))
            // Ctrl+Enter in the text area saves, like Enter in the title.
            .on_action(|action: &gpui_kit::component::input::Enter, window, cx| {
                if action.secondary {
                    window.dispatch_action(
                        Box::new(gpui_kit::base::actions::Confirm { secondary: false }),
                        cx,
                    );
                } else {
                    cx.propagate();
                }
            })
            .child(
                h_flex()
                    .items_center()
                    .gap(px(GAP_XS))
                    .flex_wrap()
                    .children(NoteKind::ALL.into_iter().map(|kind| {
                        Button::new(SharedString::from(format!("note-kind-{}", kind.as_str())))
                            .small()
                            .ghost()
                            .selected(form.kind == kind)
                            .label(kind.as_str())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(f) = this.note_form.as_mut() {
                                    f.kind = kind;
                                }
                                cx.notify();
                                window.refresh();
                            }))
                    }))
                    .child(div().flex_1())
                    .child(
                        Switch::new("note-pinned")
                            .small()
                            .checked(form.pinned)
                            .label("Pinned")
                            .on_click(cx.listener(|this, checked: &bool, window, cx| {
                                if let Some(f) = this.note_form.as_mut() {
                                    f.pinned = *checked;
                                }
                                cx.notify();
                                window.refresh();
                            })),
                    ),
            )
            .child(Input::new(&self.note_title_input).small())
            .child(Textarea::new(&self.note_body_input).h(px(120.0)))
            .when_some(form.error.clone(), |d, err| {
                d.child(div().text_size(px(TEXT_SM)).text_color(c(ERROR_TEXT)).child(err))
            })
            .into_any_element()
    }

    fn set_confirm_delete(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = self.note_form.as_mut() {
            form.confirm_delete = on;
        }
        cx.notify();
        window.refresh();
    }

    /// Save the dialog's note through the config lock, then close the dialog.
    fn save_note_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.note_form.as_ref() else {
            return;
        };
        let title = self.note_title_input.read(cx).value().trim().to_string();
        let body = self.note_body_input.read(cx).value().trim_end().to_string();
        if title.is_empty() {
            if let Some(form) = self.note_form.as_mut() {
                form.error = Some("Enter a title.".into());
            }
            cx.notify();
            window.refresh();
            return;
        }
        let (subject, editing, kind, pinned) =
            (form.subject.clone(), form.editing.clone(), form.kind, form.pinned);
        self.mutate_config(cx, false, move |cfg| match editing {
            Some(id) => {
                if let Some(note) = cfg.note_mut(&id) {
                    note.kind = kind;
                    note.title = title;
                    note.body = body;
                    note.pinned = pinned;
                    note.updated_at = chrono::Local::now();
                }
            }
            None => {
                cfg.add_note(subject, kind, title, body, "user".into(), pinned);
            }
        });
        self.close_note_form(window, cx);
    }

    fn delete_note_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.note_form.as_ref().and_then(|f| f.editing.clone()) {
            self.mutate_config(cx, false, move |cfg| {
                cfg.remove_note(&id);
            });
        }
        self.close_note_form(window, cx);
    }

    fn close_note_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.note_form = None;
        window.close_dialog(cx);
        cx.notify();
    }

    /// Notes on one disk or target. Edit and Add note open the note dialog.
    fn render_notes_panel(
        &self,
        subject: &NoteSubject,
        config: &AppConfig,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let notes: Vec<Note> = config.notes_for(subject).into_iter().cloned().collect();
        let key = match subject {
            NoteSubject::Disk(m) => format!("disk-{m}"),
            NoteSubject::Target(id) => format!("target-{id}"),
        };
        let mut panel = v_flex().pt(px(GAP_SM)).gap(px(GAP_SM)).child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(TEXT_SM))
                        .text_color(c(TEXT_3))
                        .child(match notes.len() {
                            0 => "No notes".to_string(),
                            1 => "1 note".to_string(),
                            n => format!("{n} notes"),
                        }),
                )
                .child({
                    let subject = subject.clone();
                    Button::new(SharedString::from(format!("add-note-{key}")))
                        .small()
                        .ghost()
                        .icon(IconName::Plus)
                        .label("Add note")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_note_form(subject.clone(), None, window, cx);
                        }))
                }),
        );

        for note in notes {
            panel = panel.child(self.render_note(&note, cx));
        }
        panel.into_any_element()
    }

    fn render_note(&self, note: &Note, cx: &mut Context<Self>) -> AnyElement {
        let id = note.id.clone();
        let edit_note = note.clone();
        let mut byline = format!("{} · {}", note.kind.as_str(), note.updated_at.format("%Y-%m-%d %H:%M"));
        if !note.author.is_empty() {
            byline.push_str(" · ");
            byline.push_str(&note.author);
        }
        v_flex()
            .gap(px(GAP_2XS))
            .pl(px(GAP_LG))
            .py(px(GAP_XS))
            .border_l_2()
            .border_color(c(note_tint(note.kind)))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(GAP_MD))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(TEXT_MD))
                            .text_color(c(TEXT))
                            .child(if note.pinned {
                                format!("{}  · pinned", note.title)
                            } else {
                                note.title.clone()
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("edit-note-{id}")))
                            .small()
                            .ghost()
                            .label("Edit")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_note_form(
                                    edit_note.subject.clone(),
                                    Some(edit_note.clone()),
                                    window,
                                    cx,
                                );
                            })),
                    )
                    ,
            )
            .child(
                div()
                    .text_size(px(TEXT_XS))
                    .text_color(c(note_tint(note.kind)))
                    .child(byline),
            )
            .children(note.body.lines().map(|line| {
                div()
                    .text_size(px(TEXT_SM))
                    .text_color(c(TEXT_2))
                    .child(line.to_string())
            }))
            .into_any_element()
    }

    fn render_disk_row(
        &self,
        disk: &DiskReport,
        config: &AppConfig,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let subject = NoteSubject::disk(&disk.mount_point);
        let note_count = config.notes_for(&subject).len();
        let expanded = self.expanded_disks.contains(&disk.mount_point);
        let mount = disk.mount_point.clone();
        let reason = (!disk.watched)
            .then(|| config.latest_decision(&subject).map(|n| n.title.clone()))
            .flatten();

        let mut row = v_flex()
            .id(SharedString::from(format!("disk-row-{}", disk.mount_point)))
            .border_b_1()
            .border_color(c(RULE))
            .when(expanded, |d| d.bg(row_sel()))
            .child(
                div()
                    .id(SharedString::from(format!("disk-head-{}", disk.mount_point)))
                    .cursor_pointer()
                    .when(!expanded, |d| d.hover(|s| s.bg(hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.expanded_disks.remove(&mount) {
                            this.expanded_disks.insert(mount.clone());
                        }
                        cx.notify();
                    }))
                    .child(render_disk_summary(disk, note_count, reason)),
            );

        if expanded {
            let mount_toggle = disk.mount_point.clone();
            let settings = config.disk_settings(&disk.mount_point);
            row = row.child(
                v_flex()
                    .pl(px(PAD_X + INDENT_MARK))
                    .pr(px(PAD_X))
                    .pb(px(GAP_LG))
                    .gap(px(GAP_SM))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(GAP_LG))
                            .child(
                                Switch::new(SharedString::from(format!(
                                    "watch-disk-{}",
                                    disk.mount_point
                                )))
                                .small()
                                .checked(settings.enabled)
                                .label("Watch this disk")
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let val = *checked;
                                    let mount = mount_toggle.clone();
                                    this.mutate_config(cx, true, move |cfg| {
                                        cfg.disk_settings_mut(&mount).enabled = val;
                                        cfg.prune_disk_settings();
                                    });
                                })),
                            )
                            .child(meta(format!(
                                "Warning {}% · Critical {}%{}",
                                settings.warn_percent.unwrap_or(config.disk_warn_percent),
                                settings
                                    .critical_percent
                                    .unwrap_or(config.disk_critical_percent),
                                if settings.warn_percent.is_some()
                                    || settings.critical_percent.is_some()
                                {
                                    " (this disk)"
                                } else {
                                    ""
                                }
                            ))),
                    )
                    .child(self.render_notes_panel(&subject, config, cx)),
            );
        }
        row.into_any_element()
    }

    fn add_project_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.root_input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            self.form_feedback = Some("Enter a directory path to watch for projects.".into());
            cx.notify();
            return;
        }
        self.mutate_config(cx, true, |cfg| {
            if !cfg.project_roots.contains(&raw) {
                cfg.project_roots.push(raw);
            }
        });
        self.root_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.form_feedback = None;
    }

    fn add_custom_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.target_name_input.read(cx).value().trim().to_string();
        let raw_val = self.target_value_input.read(cx).value().trim().to_string();

        if name.is_empty() || raw_val.is_empty() {
            self.form_feedback = Some("Enter both a name and a path or folder pattern.".into());
            cx.notify();
            return;
        }

        let items: Vec<String> = raw_val
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        if items.is_empty() {
            self.form_feedback = Some("Enter at least one path or folder name.".into());
            cx.notify();
            return;
        }

        let slug: String = name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let id = format!("custom-{}-{}", slug, chrono::Local::now().timestamp());
        let (category, description, kind) = match self.new_target_mode {
            NewTargetMode::Path => (
                "Custom Path".to_string(),
                items.join(", "),
                WatchKind::Paths { paths: items },
            ),
            NewTargetMode::ProjectPattern => (
                "Custom Pattern".to_string(),
                format!("Matches {} under project roots", items.join(", ")),
                WatchKind::ProjectPattern { dir_names: items },
            ),
        };

        let target = WatchTarget {
            id,
            name,
            category,
            description,
            enabled: true,
            threshold_gb: self.new_target_threshold_gb,
            builtin: false,
            kind,
        };

        self.mutate_config(cx, true, |cfg| {
            cfg.targets.push(target);
        });
        self.target_name_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.target_value_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.form_feedback = None;
    }

    fn render_title_bar(
        &self,
        scanning: bool,
        alert_count: usize,
        worst: Severity,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let shared_close = self.shared.clone();
        let (status, sev) = if scanning {
            ("Scanning".to_string(), None)
        } else if alert_count == 0 {
            ("All clear".to_string(), Some(Severity::Ok))
        } else if alert_count == 1 {
            ("1 alert".to_string(), Some(worst))
        } else {
            (format!("{alert_count} alerts"), Some(worst))
        };
        let dot = match sev {
            None => WORKING,
            Some(Severity::Ok) => OK,
            Some(s) => mark(s),
        };

        TitleBar::new()
            .on_close_window(move |_, window, cx| {
                let keep_bg = shared_close
                    .lock()
                    .map(|g| g.config.run_in_background)
                    .unwrap_or(true);
                window.remove_window();
                if !keep_bg {
                    cx.quit();
                }
            })
            .child(
                h_flex()
                    .flex_1()
                    .items_center()
                    .justify_between()
                    .pr(px(GAP_MD))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(GAP_LG))
                            .child(
                                div()
                                    .text_size(px(TEXT_MD))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c(TEXT))
                                    .child("Disk Monitor"),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(GAP_SM))
                                    .child(div().size(px(6.0)).rounded_full().bg(c(dot)))
                                    .child(
                                        div()
                                            .text_size(px(TEXT_SM))
                                            .text_color(c(TEXT_3))
                                            .child(status),
                                    ),
                            ),
                    )
                    .child(
                        Button::new("scan-now-btn")
                            .small()
                            .ghost()
                            .loading(scanning)
                            .label(if scanning { "Scanning" } else { "Scan now" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Ok(guard) = this.shared.lock() {
                                    guard.trigger_scan();
                                }
                                cx.notify();
                            })),
                    ),
            )
    }

    /// The page list, as Skiff's Settings draws it: 40px rows on rules, a
    /// count at the right, and a 2px bar at the current page.
    fn render_nav(&self, counts: [String; 4], cx: &mut Context<Self>) -> impl IntoElement {
        let now = self.tab;
        let tab = |tab: ActiveTab, count: String, cx: &mut Context<Self>| {
            let on = tab == now;
            div()
                .id(SharedString::from(format!("nav-{}", tab.name())))
                .h(px(ROW_H))
                .flex_none()
                .relative()
                .flex()
                .items_center()
                .gap(px(GAP_MD))
                .px(px(PAD_X))
                .border_b_1()
                .border_color(c(RULE))
                .text_size(px(TEXT_MD))
                .text_color(c(if on { TEXT } else { TEXT_2 }))
                .cursor_pointer()
                .when(on, |d| {
                    d.bg(row_sel()).child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(2.0))
                            .bg(c(SEL_BAR)),
                    )
                })
                .when(!on, |d| d.hover(|s| s.bg(hover()).text_color(c(TEXT))))
                .child(div().flex_1().min_w_0().truncate().child(tab.name()))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(TEXT_SM))
                        .text_color(c(TEXT_3))
                        .child(count),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    cx.notify();
                }))
        };
        let [overview, targets, alerts, settings] = counts;

        v_flex()
            .w(px(184.0))
            .flex_none()
            .h_full()
            .bg(c(ITEM))
            .border_r_1()
            .border_color(c(RULE))
            .child(band("Monitor"))
            .child(tab(ActiveTab::Overview, overview, cx))
            .child(tab(ActiveTab::Targets, targets, cx))
            .child(tab(ActiveTab::Alerts, alerts, cx))
            .child(band("App"))
            .child(tab(ActiveTab::Settings, settings, cx))
    }

    fn render_overview(
        &self,
        snapshot: Option<&ScanSnapshot>,
        config: &AppConfig,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(snap) = snapshot else {
            return empty("Scanning disks", "The first scan runs at start. It takes a few seconds.");
        };

        let top_targets: Vec<&TargetReport> = snap
            .targets
            .iter()
            .filter(|t| t.enabled && t.total_bytes > 0)
            .take(5)
            .collect();

        v_flex()
            .child(band_with(
                "Mounted disks",
                meta(format!(
                    "Warning {}% · Critical {}%",
                    config.disk_warn_percent, config.disk_critical_percent
                )),
            ))
            .children(
                snap.disks
                    .iter()
                    .map(|d| self.render_disk_row(d, config, cx))
                    .collect::<Vec<_>>(),
            )
            .when(snap.unreadable_count() > 0, |d| {
                d.child(band_with(
                    "Access",
                    meta(format!(
                        "{} path{} could not be read",
                        snap.unreadable_count(),
                        if snap.unreadable_count() == 1 { "" } else { "s" }
                    )),
                ))
                .child(render_access_notice(snap))
            })
            .child(band_with(
                "Largest targets",
                meta(format!("{} watched", format_bytes(snap.total_watched_bytes()))),
            ))
            .child(if top_targets.is_empty() {
                empty(
                    "Nothing to report",
                    "No enabled cache or build folder holds data yet.",
                )
            } else {
                v_flex()
                    .children(top_targets.into_iter().map(render_compact_target_row))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_targets(
        &self,
        snapshot: Option<&ScanSnapshot>,
        config: &AppConfig,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(snap) = snapshot else {
            return empty("Scanning targets", "Sizes show when the scan is complete.");
        };

        v_flex()
            .child(band_with(
                "Watch targets",
                meta("Select a row to see its largest folders."),
            ))
            .children(snap.targets.iter().map(|target| -> AnyElement {
                let expanded = self.expanded_targets.contains(&target.id);
                let target_id = target.id.clone();
                let pct = if target.threshold_bytes > 0 {
                    (target.total_bytes as f32 / target.threshold_bytes as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let subject = NoteSubject::target(&target.id);
                let note_count = config.notes_for(&subject).len();
                // Every row opens: notes can be added to any target.
                let can_open = true;
                let name_color = if target.enabled { TEXT } else { TEXT_DIM };

                v_flex()
                    .id(SharedString::from(format!("target-row-{}", target.id)))
                    .gap(px(GAP_SM))
                    .px(px(PAD_X))
                    .py(px(ROW_PAD_Y))
                    .border_b_1()
                    .border_color(c(RULE))
                    .when(expanded, |d| d.bg(row_sel()))
                    .when(can_open && !expanded, |d| d.hover(|s| s.bg(hover())))
                    .child(
                        // Only the header opens and closes the row, so clicks in the open
                        // part (notes, buttons) never close it.
                        h_flex()
                            .id(SharedString::from(format!("target-head-{}", target.id)))
                            .when(can_open, |d| {
                                d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.expanded_targets.remove(&target_id) {
                                        this.expanded_targets.insert(target_id.clone());
                                    }
                                    cx.notify();
                                }))
                            })
                            .items_center()
                            .gap(px(GAP_LG))
                            .child(
                                div().w(px(CHEVRON_W)).flex_none().when(can_open, |d| {
                                    d.child(
                                        Icon::new(if expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .xsmall()
                                        .text_color(c(TEXT_3)),
                                    )
                                }),
                            )
                            .child(square(target.severity))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(TEXT_MD))
                                    .text_color(c(name_color))
                                    .child(target.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(TEXT_SM))
                                    .text_color(c(TEXT_3))
                                    .child(target.category.clone()),
                            )
                            .when_some(state_words(target.severity), |d, (w, tint)| {
                                d.child(div().text_size(px(TEXT_SM)).text_color(c(tint)).child(w))
                            })
                            .when(note_count > 0, |d| d.child(note_badge(note_count)))
                            .when(target.enabled && target.unreadable_count > 0, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(TEXT_SM))
                                        .text_color(c(WAITING_TEXT))
                                        .child(format!("{} unreadable", target.unreadable_count)),
                                )
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(TEXT_SM))
                                    .text_color(c(TEXT_DIM))
                                    .child(matches(target.match_count)),
                            )
                            .child(if target.enabled {
                                size_of(target.total_bytes, target.threshold_gb).into_any_element()
                            } else {
                                div()
                                    .text_size(px(TEXT_SM))
                                    .text_color(c(TEXT_DIM))
                                    .child("Paused")
                                    .into_any_element()
                            }),
                    )
                    .when(target.enabled, |d| d.child(div().pl(px(INDENT_CHEVRON)).child(bar(pct, target.severity))))
                    .when(expanded, |d| {
                        d.child(
                            v_flex()
                                .pl(px(INDENT_CHEVRON))
                                .pt(px(GAP_XS))
                                .child(
                                    div()
                                        .pb(px(GAP_XS))
                                        .text_size(px(TEXT_SM))
                                        .text_color(c(TEXT_3))
                                        .child(target.description.clone()),
                                )
                                .children(target.top_hits.iter().map(|hit| {
                                    h_flex()
                                        .h(px(24.0))
                                        .items_center()
                                        .gap(px(GAP_LG))
                                        .font_family(MONO)
                                        .text_size(px(TEXT_SM))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(c(TEXT_2))
                                                .child(display_path(&hit.path)),
                                        )
                                        .when_some(hit.source.as_ref(), |row, source| {
                                            let age = hit
                                                .measured_at
                                                .map(disk_monitor::docker::age_text)
                                                .unwrap_or_else(|| "unknown".into());
                                            row.child(
                                                div()
                                                    .flex_none()
                                                    .text_color(c(TEXT_3))
                                                    .child(format!("{source}, {age}")),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_color(c(TEXT_3))
                                                .child(format_bytes(hit.bytes)),
                                        )
                                }))
                                .when(!target.unreadable.is_empty(), |d| {
                                    d.child(render_unreadable(
                                        target.unreadable_count,
                                        &target.unreadable,
                                    ))
                                })
                                .child(self.render_notes_panel(&subject, config, cx)),
                        )
                    })
                    .into_any_element()
            }).collect::<Vec<_>>())
            .into_any_element()
    }

    fn render_alerts(&self, active: usize, cx: &mut Context<Self>) -> AnyElement {
        let events = self
            .shared
            .lock()
            .map(|g| g.alerts.history().to_vec())
            .unwrap_or_default();
        let has_events = !events.is_empty();

        v_flex()
            .child(band_with(
                "Alert history",
                h_flex()
                    .items_center()
                    .gap(px(GAP_LG))
                    .child(meta(match active {
                        0 => "None active now".to_string(),
                        1 => "1 active now".to_string(),
                        n => format!("{n} active now"),
                    }))
                    .child(Button::new("clear-alerts-btn")
                    .small()
                    .ghost()
                    .label("Clear log")
                    .disabled(!has_events)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Ok(mut guard) = this.shared.lock() {
                            guard.alerts.clear_history();
                        }
                        cx.notify();
                    })))
                    .into_any_element(),
            ))
            .child(if !has_events && active > 0 {
                empty(
                    "Log is clear",
                    "Active alerts still show on Overview and Targets until usage drops.",
                )
            } else if !has_events {
                empty(
                    "No alerts",
                    "An alert shows here when a disk or target goes over its limit.",
                )
            } else {
                v_flex()
                    .children(events.into_iter().map(|ev| {
                        v_flex()
                            .gap(px(GAP_XS))
                            .px(px(PAD_X))
                            .py(px(ROW_PAD_Y))
                            .border_b_1()
                            .border_color(c(RULE))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(GAP_LG))
                                    .child(square(ev.severity))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(TEXT_MD))
                                            .text_color(c(TEXT))
                                            .child(ev.title),
                                    )
                                    .when_some(state_words(ev.severity), |d, (w, tint)| {
                                        d.child(
                                            div().text_size(px(TEXT_SM)).text_color(c(tint)).child(w),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_family(MONO)
                                            .text_size(px(TEXT_SM))
                                            .text_color(c(TEXT_3))
                                            .child(alert_time(ev.timestamp)),
                                    ),
                            )
                            .child(
                                div()
                                    .pl(px(INDENT_MARK))
                                    .text_size(px(TEXT_SM))
                                    .text_color(c(TEXT_3))
                                    .child(if ev.notified {
                                        ev.detail
                                    } else {
                                        format!("{} · Not notified", ev.detail)
                                    }),
                            )
                    }))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_settings(&self, config: &AppConfig, cx: &mut Context<Self>) -> AnyElement {
        let cfg_file = display_path(&config_path());

        v_flex()
            .child(band("Thresholds"))
            .child(stepper_row(
                "Disk warning",
                format!("{}%", config.disk_warn_percent),
                "warn-dec",
                "warn-inc",
                cx.listener(|this, _, _, cx| {
                    this.mutate_config(cx, true, |c| {
                        c.disk_warn_percent = c.disk_warn_percent.saturating_sub(5).max(50);
                    });
                }),
                cx.listener(|this, _, _, cx| {
                    this.mutate_config(cx, true, |c| {
                        c.disk_warn_percent =
                            (c.disk_warn_percent + 5).min(c.disk_critical_percent.saturating_sub(5));
                    });
                }),
            ))
            .child(stepper_row(
                "Disk critical",
                format!("{}%", config.disk_critical_percent),
                "crit-dec",
                "crit-inc",
                cx.listener(|this, _, _, cx| {
                    this.mutate_config(cx, true, |c| {
                        c.disk_critical_percent = c
                            .disk_critical_percent
                            .saturating_sub(5)
                            .max(c.disk_warn_percent + 5);
                    });
                }),
                cx.listener(|this, _, _, cx| {
                    this.mutate_config(cx, true, |c| {
                        c.disk_critical_percent = (c.disk_critical_percent + 5).min(98);
                    });
                }),
            ))
            .child(stepper_row(
                "Scan interval",
                format!("{} min", config.scan_interval_minutes),
                "int-dec",
                "int-inc",
                cx.listener(|this, _, _, cx| {
                    this.mutate_config(cx, false, |c| {
                        c.scan_interval_minutes = match c.scan_interval_minutes {
                            0..=5 => 1,
                            6..=15 => 5,
                            16..=30 => 15,
                            _ => 30,
                        };
                    });
                }),
                cx.listener(|this, _, _, cx| {
                    this.mutate_config(cx, false, |c| {
                        c.scan_interval_minutes = match c.scan_interval_minutes {
                            0..=1 => 5,
                            2..=5 => 15,
                            6..=15 => 30,
                            _ => 60,
                        };
                    });
                }),
            ))
            .child(stepper_row(
                "Alert cooldown",
                format!("{} min", config.alert_cooldown_minutes),
                "cool-dec",
                "cool-inc",
                cx.listener(|this, _, _, cx| {
                    this.mutate_config(cx, false, |c| {
                        c.alert_cooldown_minutes = c.alert_cooldown_minutes.saturating_sub(15).max(5);
                    });
                }),
                cx.listener(|this, _, _, cx| {
                    this.mutate_config(cx, false, |c| {
                        c.alert_cooldown_minutes = (c.alert_cooldown_minutes + 15).min(360);
                    });
                }),
            ))
            .child(band("Background"))
            .child(
                row()
                    .child(label_cell("Desktop notifications"))
                    .child(
                        Switch::new("toggle-notify")
                            .small()
                            .checked(config.desktop_notifications)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                let val = *checked;
                                this.mutate_config(cx, false, |c| c.desktop_notifications = val);
                            })),
                    ),
            )
            .child(
                row()
                    .child(label_cell(if cfg!(target_os = "macos") {
                        "Keep running in the menu bar when the window closes"
                    } else {
                        "Keep running in the tray when the window closes"
                    }))
                    .child(
                        Switch::new("toggle-bg")
                            .small()
                            .checked(config.run_in_background)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                let val = *checked;
                                this.mutate_config(cx, false, |c| c.run_in_background = val);
                            })),
                    ),
            )
            .child(band("Project roots"))
            .children(config.project_roots.iter().enumerate().map(|(idx, root)| {
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO)
                            .text_size(px(TEXT_SM))
                            .text_color(c(TEXT_2))
                            .child(root.clone()),
                    )
                    .child(
                        Button::new(SharedString::from(format!("rm-root-{idx}")))
                            .small()
                            .ghost()
                            .label("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mutate_config(cx, true, |c| {
                                    if idx < c.project_roots.len() {
                                        c.project_roots.remove(idx);
                                    }
                                });
                            })),
                    )
            }))
            .child(
                row()
                    .gap(px(GAP_MD))
                    .child(div().flex_1().child(Input::new(&self.root_input).small().cleanable(true)))
                    .child(
                        Button::new("add-root-btn")
                            .small()
                            .primary()
                            .label("Add root")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_project_root(window, cx);
                            })),
                    ),
            )
            .child(band_with(
                "Watch targets",
                Button::new("reset-targets-btn")
                    .small()
                    .ghost()
                    .label("Reset preloaded")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.mutate_config(cx, true, |c| {
                            c.targets = default_watch_targets();
                        });
                    }))
                    .into_any_element(),
            ))
            .children(config.targets.iter().enumerate().map(|(idx, target)| {
                let enabled = target.enabled;
                row()
                    .child(
                        Switch::new(SharedString::from(format!("toggle-target-{idx}")))
                            .small()
                            .checked(enabled)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let val = *checked;
                                this.mutate_config(cx, true, |c| {
                                    if let Some(t) = c.targets.get_mut(idx) {
                                        t.enabled = val;
                                    }
                                });
                            })),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_baseline()
                            .gap(px(GAP_MD))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(TEXT_MD))
                                    .text_color(c(if enabled { TEXT } else { TEXT_DIM }))
                                    .child(target.name.clone()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(TEXT_SM))
                                    .text_color(c(TEXT_3))
                                    .child(target.category.clone()),
                            ),
                    )
                    .child(stepper(
                        format!("{:.1} GB", target.threshold_gb),
                        SharedString::from(format!("th-dec-{idx}")),
                        SharedString::from(format!("th-inc-{idx}")),
                        cx.listener(move |this, _, _, cx| {
                            this.mutate_config(cx, true, |c| {
                                if let Some(t) = c.targets.get_mut(idx) {
                                    t.threshold_gb = (t.threshold_gb - 1.0).max(0.5);
                                }
                            });
                        }),
                        cx.listener(move |this, _, _, cx| {
                            this.mutate_config(cx, true, |c| {
                                if let Some(t) = c.targets.get_mut(idx) {
                                    t.threshold_gb = (t.threshold_gb + 1.0).min(500.0);
                                }
                            });
                        }),
                    ))
                    .child(div().w(px(24.0)).flex_none().when(!target.builtin, |d| {
                        d.child(
                            Button::new(SharedString::from(format!("rm-target-{idx}")))
                                .small()
                                .ghost()
                                .icon(IconName::Close)
                                .tooltip("Remove target")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.mutate_config(cx, true, |c| {
                                        if idx < c.targets.len() {
                                            c.targets.remove(idx);
                                        }
                                    });
                                })),
                        )
                    }))
            }))
            .child(band("Add a target"))
            .child(
                v_flex()
                    .gap(px(GAP_MD))
                    .px(px(PAD_X))
                    .py(px(ROW_PAD_Y))
                    .border_b_1()
                    .border_color(c(RULE))
                    .child(
                        TabBar::new("custom-target-mode")
                            .segmented()
                            .small()
                            .selected_index(match self.new_target_mode {
                                NewTargetMode::Path => 0,
                                NewTargetMode::ProjectPattern => 1,
                            })
                            .on_click(cx.listener(|this, idx: &usize, _, cx| {
                                this.new_target_mode = if *idx == 0 {
                                    NewTargetMode::Path
                                } else {
                                    NewTargetMode::ProjectPattern
                                };
                                cx.notify();
                            }))
                            .child(Tab::new().label("Exact paths"))
                            .child(Tab::new().label("Folder names in projects")),
                    )
                    .child(Input::new(&self.target_name_input).small().cleanable(true))
                    .child(Input::new(&self.target_value_input).small().cleanable(true))
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(GAP_MD))
                                    .child(label_cell("Limit"))
                                    .child(stepper(
                                        format!("{:.1} GB", self.new_target_threshold_gb),
                                        "new-th-dec".into(),
                                        "new-th-inc".into(),
                                        cx.listener(|this, _, _, cx| {
                                            this.new_target_threshold_gb =
                                                (this.new_target_threshold_gb - 1.0).max(0.5);
                                            cx.notify();
                                        }),
                                        cx.listener(|this, _, _, cx| {
                                            this.new_target_threshold_gb =
                                                (this.new_target_threshold_gb + 1.0).min(500.0);
                                            cx.notify();
                                        }),
                                    )),
                            )
                            .child(
                                Button::new("add-target-btn")
                                    .small()
                                    .primary()
                                    .label("Add target")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_custom_target(window, cx);
                                    })),
                            ),
                    )
                    .when_some(self.form_feedback.clone(), |el, msg| {
                        el.child(div().text_size(px(TEXT_SM)).text_color(c(WAITING_TEXT)).child(msg))
                    }),
            )
            .child(
                h_flex()
                    .gap(px(GAP_MD))
                    .px(px(PAD_X))
                    .py(px(ROW_PAD_Y))
                    .text_size(px(TEXT_SM))
                    .text_color(c(TEXT_3))
                    .child("Config file")
                    .child(div().min_w_0().truncate().font_family(MONO).child(cfg_file)),
            )
            .into_any_element()
    }
}

impl Render for DiskMonitorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (config, snapshot, scanning, status_msg, scan_started_at) = {
            let guard = self.shared.lock().unwrap();
            (
                guard.config.clone(),
                guard.snapshot.clone(),
                guard.scanning,
                guard.status_message.clone(),
                guard.scan_started_at,
            )
        };
        let long_scan_secs = scan_started_at
            .map(|t| t.elapsed().as_secs())
            .filter(|secs| scanning && *secs >= LONG_SCAN_SECS);

        let alert_count = snapshot
            .as_ref()
            .map(ScanSnapshot::active_alert_count)
            .unwrap_or(0);
        let worst = snapshot
            .as_ref()
            .map(ScanSnapshot::worst_severity)
            .unwrap_or(Severity::Ok);

        let (footer_left, footer_error) = if let Some(msg) = status_msg {
            (msg, true)
        } else if let Some(secs) = long_scan_secs {
            (long_scan_message(secs), false)
        } else if let Some(snap) = &snapshot {
            (
                format!(
                    "Last scan {} · {} ms",
                    snap.scanned_at.format("%H:%M:%S"),
                    snap.duration_ms
                ),
                false,
            )
        } else {
            ("Starting the background monitor".to_string(), false)
        };

        let counts = [
            snapshot
                .as_ref()
                .map(|s| s.disks.len().to_string())
                .unwrap_or_default(),
            snapshot
                .as_ref()
                .map(|s| format_bytes(s.total_watched_bytes()))
                .unwrap_or_default(),
            if alert_count > 0 {
                alert_count.to_string()
            } else {
                String::new()
            },
            String::new(),
        ];

        let body = match self.tab {
            ActiveTab::Overview => self.render_overview(snapshot.as_ref(), &config, cx),
            ActiveTab::Targets => self.render_targets(snapshot.as_ref(), &config, cx),
            ActiveTab::Alerts => self.render_alerts(alert_count, cx),
            ActiveTab::Settings => self.render_settings(&config, cx),
        };

        window_border().shadow_size(px(0.0)).child(
            v_flex()
                .size_full()
                .bg(c(BG))
                .text_color(c(TEXT))
                .font_family("Inter")
                .child(self.render_title_bar(scanning, alert_count, worst, cx))
                .child(
                    h_flex()
                        .flex_1()
                        .min_h(px(0.0))
                        .items_start()
                        .child(self.render_nav(counts, cx))
                        .child(
                            div()
                                .id("main-scroll-body")
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .overflow_y_scrollbar()
                                .child(body),
                        ),
                )
                .child(
                    h_flex()
                        .h(px(28.0))
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .gap(px(GAP_LG))
                        .px(px(PAD_X))
                        .bg(c(BG_DEEP))
                        .border_t_1()
                        .border_color(c(RULE))
                        .text_size(px(TEXT_SM))
                        .text_color(c(TEXT_3))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when(footer_error, |d| d.text_color(c(ERROR_TEXT)))
                                .child(footer_left),
                        )
                        .child(div().flex_none().child(if config.run_in_background {
                            format!("Read only · Runs in the {}", crate::tray::TRAY_NAME)
                        } else {
                            "Read only · Quits on close".to_string()
                        })),
                ),
        )
    }
}

/// A scan running longer than this may be waiting on a macOS privacy prompt.
const LONG_SCAN_SECS: u64 = 15;

fn long_scan_message(secs: u64) -> String {
    if cfg!(target_os = "macos") {
        format!("Scanning for {secs} s. If macOS asks for access to a folder, answer it to continue.")
    } else {
        format!("Scanning for {secs} s. Large folders take longer.")
    }
}

/// Unreadable paths under one target: a count, the first paths, and the fix-it hint.
fn render_unreadable(count: usize, issues: &[ScanIssue]) -> AnyElement {
    let mut hints: Vec<String> = Vec::new();
    for hint in issues.iter().filter_map(|i| i.hint.clone()) {
        if !hints.contains(&hint) {
            hints.push(hint);
        }
    }
    v_flex()
        .pt(px(GAP_SM))
        .gap(px(GAP_2XS))
        .text_size(px(TEXT_SM))
        .child(div().text_color(c(WAITING_TEXT)).child(format!(
            "{count} path{} could not be read. Their sizes are not counted.",
            if count == 1 { "" } else { "s" }
        )))
        .children(issues.iter().take(5).map(|i| {
            div()
                .font_family(MONO)
                .truncate()
                .text_color(c(TEXT_3))
                .child(format!("{} ({})", display_path(&i.path), i.message))
        }))
        .when(count > 5, |d| {
            d.child(div().text_color(c(TEXT_DIM)).child(format!("and {} more", count - 5)))
        })
        .children(hints.into_iter().map(|h| div().text_color(c(TEXT_2)).child(h)))
        .into_any_element()
}

/// Overview notice: unreadable project roots and the distinct fix-it hints.
fn render_access_notice(snap: &ScanSnapshot) -> AnyElement {
    v_flex()
        .px(px(PAD_X))
        .py(px(ROW_PAD_Y))
        .gap(px(GAP_XS))
        .border_b_1()
        .border_color(c(RULE))
        .text_size(px(TEXT_SM))
        .child(
            div()
                .text_color(c(WAITING_TEXT))
                .child("Sizes under these paths are not counted. Open Targets for the paths."),
        )
        .children(snap.root_issues.iter().map(|i| {
            div()
                .font_family(MONO)
                .truncate()
                .text_color(c(TEXT_3))
                .child(format!("Project root {} ({})", display_path(&i.path), i.message))
        }))
        .children(
            snap.permission_hints()
                .into_iter()
                .map(|h| div().text_color(c(TEXT_2)).child(h)),
        )
        .into_any_element()
}

impl ActiveTab {
    fn name(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Targets => "Targets",
            Self::Alerts => "Alerts",
            Self::Settings => "Settings",
        }
    }
}

/// `.set-band`: a 40px head over a group of rows, in small semibold words.
fn band(words: &'static str) -> Div {
    h_flex()
        .h(px(ROW_H))
        .flex_none()
        .items_center()
        .justify_between()
        .gap(px(GAP_LG))
        .px(px(PAD_X))
        .bg(c(HEAD))
        .border_b_1()
        .border_color(c(RULE))
        .child(
            div()
                .text_size(px(TEXT_XS))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(TEXT_3))
                .child(words),
        )
}

fn band_with(words: &'static str, right: AnyElement) -> Div {
    band(words).child(right)
}

fn meta(words: impl Into<SharedString>) -> AnyElement {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(TEXT_SM))
        .text_color(c(TEXT_3))
        .child(words.into())
        .into_any_element()
}

/// A 40px row of cells on a rule.
fn row() -> Div {
    h_flex()
        .min_h(px(ROW_H))
        .items_center()
        .gap(px(GAP_LG))
        .px(px(PAD_X))
        .border_b_1()
        .border_color(c(RULE))
}

fn label_cell(words: &'static str) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .text_size(px(TEXT_MD))
        .text_color(c(TEXT_2))
        .child(words)
}

/// The square of a thing's state.
fn square(sev: Severity) -> Div {
    div().size(px(MARK)).flex_none().rounded(px(2.0)).bg(c(mark(sev)))
}

/// A 3px usage bar; `fraction` is 0..1.
fn bar(fraction: f32, sev: Severity) -> Div {
    div()
        .h(px(3.0))
        .w_full()
        .rounded(px(2.0))
        .bg(c(RULE))
        .child(
            div()
                .h_full()
                .rounded(px(2.0))
                .w(relative(fraction.clamp(0.0, 1.0)))
                .bg(c(bar_fill(sev))),
        )
}

/// "4.2 GB / 10 GB": the size, then its limit in a quieter tone.
fn size_of(bytes: u64, limit_gb: f64) -> Div {
    h_flex()
        .flex_none()
        .gap(px(GAP_XS))
        .font_family(MONO)
        .text_size(px(TEXT_SM))
        .child(div().text_color(c(TEXT)).child(format_bytes(bytes)))
        .child(div().text_color(c(TEXT_DIM)).child(format!("/ {limit_gb:.0} GB")))
}

fn empty(title: &'static str, detail: &'static str) -> AnyElement {
    v_flex()
        .items_center()
        .gap(px(GAP_XS))
        .px(px(24.0))
        .py(px(40.0))
        .child(div().text_size(px(TEXT_MD)).text_color(c(TEXT_2)).child(title))
        .child(div().text_size(px(TEXT_SM)).text_color(c(TEXT_3)).child(detail))
        .into_any_element()
}

/// Time of day for today's alerts, date and time for older ones.
fn alert_time(ts: chrono::DateTime<chrono::Local>) -> String {
    if ts.date_naive() == chrono::Local::now().date_naive() {
        ts.format("%H:%M:%S").to_string()
    } else {
        ts.format("%b %-d %H:%M").to_string()
    }
}

fn note_tint(kind: NoteKind) -> u32 {
    match kind {
        NoteKind::Decision => WORKING,
        NoteKind::Procedure => OK,
        NoteKind::Warning => WAITING,
        NoteKind::History => TEXT_3,
        NoteKind::Info => TEXT_DIM,
    }
}

fn note_badge(count: usize) -> Div {
    div()
        .flex_none()
        .text_size(px(TEXT_SM))
        .text_color(c(TEXT_3))
        .child(if count == 1 {
            "1 note".to_string()
        } else {
            format!("{count} notes")
        })
}

/// The always-visible part of a disk row; `reason` explains a disk whose watch is off.
fn render_disk_summary(disk: &DiskReport, note_count: usize, reason: Option<String>) -> Div {
    let detail = if disk.name.is_empty() {
        disk.file_system.clone()
    } else {
        format!("{} · {}", disk.file_system, disk.name)
    };

    v_flex()
        .gap(px(GAP_MD))
        .px(px(PAD_X))
        .py(px(ROW_PAD_Y))
        .child(
            h_flex()
                .items_center()
                .gap(px(GAP_LG))
                .child(square(disk.severity))
                .child(
                    div()
                        .flex_none()
                        .font_family(MONO)
                        .text_size(px(TEXT_MD))
                        .text_color(c(TEXT))
                        .child(disk.mount_point.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(TEXT_SM))
                        .text_color(c(TEXT_3))
                        .child(detail),
                )
                .when_some(state_words(disk.severity), |d, (w, tint)| {
                    d.child(div().text_size(px(TEXT_SM)).text_color(c(tint)).child(w))
                })
                .when(!disk.watched, |d| {
                    d.child(div().text_size(px(TEXT_SM)).text_color(c(TEXT_DIM)).child("Not watched"))
                })
                .when(note_count > 0, |d| d.child(note_badge(note_count)))
                .child(
                    div()
                        .flex_none()
                        .font_family(MONO)
                        .text_size(px(TEXT_SM))
                        .text_color(c(TEXT_3))
                        .child(format!(
                            "{} free of {}",
                            format_bytes(disk.available_bytes),
                            format_bytes(disk.total_bytes)
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(52.0))
                        .text_right()
                        .font_family(MONO)
                        .text_size(px(TEXT_MD))
                        .text_color(c(TEXT))
                        .child(format!("{:.1}%", disk.used_percent)),
                ),
        )
        .child(div().pl(px(INDENT_MARK)).child(bar(disk.used_percent as f32 / 100.0, disk.severity)))
        .when_some(reason, |d, reason| {
            d.child(
                div()
                    .pl(px(INDENT_MARK))
                    .text_size(px(TEXT_SM))
                    .text_color(c(TEXT_3))
                    .child(format!("Watch off: {reason}")),
            )
        })
}

fn matches(n: usize) -> String {
    format!("{n} match{}", if n == 1 { "" } else { "es" })
}

fn render_compact_target_row(target: &TargetReport) -> impl IntoElement {
    row()
        .child(square(target.severity))
        .child(
            div()
                .flex_none()
                .text_size(px(TEXT_MD))
                .text_color(c(TEXT))
                .child(target.name.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(TEXT_SM))
                .text_color(c(TEXT_3))
                .child(target.category.clone()),
        )
        .when_some(state_words(target.severity), |d, (w, tint)| {
            d.child(div().text_size(px(TEXT_SM)).text_color(c(tint)).child(w))
        })
        .child(size_of(target.total_bytes, target.threshold_gb))
}

/// − value +, with the value in mono.
fn stepper(
    value: String,
    dec_id: SharedString,
    inc_id: SharedString,
    on_dec: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    on_inc: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .flex_none()
        .items_center()
        .gap(px(GAP_2XS))
        .child(Button::new(dec_id).small().ghost().icon(IconName::Minus).on_click(on_dec))
        .child(
            div()
                .min_w(px(60.0))
                .text_center()
                .font_family(MONO)
                .text_size(px(TEXT_SM))
                .text_color(c(TEXT))
                .child(value),
        )
        .child(Button::new(inc_id).small().ghost().icon(IconName::Plus).on_click(on_inc))
}

fn stepper_row(
    label: &'static str,
    value: String,
    dec_id: &'static str,
    inc_id: &'static str,
    on_dec: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    on_inc: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    row()
        .child(label_cell(label))
        .child(stepper(value, dec_id.into(), inc_id.into(), on_dec, on_inc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn monitor(config: AppConfig, fingerprint: Option<ConfigFingerprint>) -> SharedMonitor {
        let (scan_trigger, _rx) = std::sync::mpsc::channel();
        SharedMonitor {
            config,
            snapshot: None,
            scanning: false,
            scan_started_at: None,
            alerts: AlertEngine::new(),
            status_message: None,
            tray: None,
            scan_trigger,
            generation: Arc::new(AtomicU64::new(0)),
            config_fingerprint: fingerprint,
            demo: false,
        }
    }

    #[test]
    fn window_change_keeps_a_cli_change_made_since_the_last_reload() {
        let dir = std::env::temp_dir().join(format!("disk-monitor-apply-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.toml");
        AppConfig::with_presets(false).save_to(&path).unwrap();
        let mut shared = monitor(
            AppConfig::try_load_existing_from(&path).unwrap().unwrap(),
            ConfigFingerprint::of(&path),
        );

        // The CLI adds a note. The window has not reloaded yet.
        let mut cli = AppConfig::try_load_existing_from(&path).unwrap().unwrap();
        cli.add_note(
            NoteSubject::target("rust-target"),
            NoteKind::Decision,
            "from the CLI".into(),
            String::new(),
            "agent:test".into(),
            false,
        );
        cli.save_to(&path).unwrap();

        // The user changes a setting in the window: the note survives.
        assert!(shared.apply_config_change_at(&path, |c| c.disk_warn_percent = 70));
        let on_disk = AppConfig::try_load_existing_from(&path).unwrap().unwrap();
        assert_eq!(on_disk.disk_warn_percent, 70);
        assert!(on_disk.notes.iter().any(|n| n.title == "from the CLI"));

        // A broken file is not written over, and the window says why.
        fs::write(&path, "not = = toml").unwrap();
        assert!(!shared.apply_config_change_at(&path, |c| c.disk_warn_percent = 60));
        assert_eq!(fs::read_to_string(&path).unwrap(), "not = = toml");
        assert!(shared.status_message.as_deref().unwrap_or("").contains("Change not saved"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_picks_up_external_config_changes() {
        let dir = std::env::temp_dir().join(format!("disk-monitor-reload-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.toml");

        // App starts unconfigured: no file yet.
        let mut shared = monitor(AppConfig::default(), ConfigFingerprint::of(&path));
        assert!(!shared.reload_config_from_if_changed(&path));

        // The CLI writes a configuration.
        let mut external = AppConfig::with_presets(false);
        external.project_roots = vec!["/tmp/projects".into()];
        external.save_to(&path).unwrap();
        assert!(shared.reload_config_from_if_changed(&path));
        assert_eq!(shared.config.project_roots, vec!["/tmp/projects".to_string()]);
        assert!(!shared.config.targets.is_empty());
        assert!(shared.generation.load(Ordering::Relaxed) > 0);

        // Unchanged file: no reload.
        assert!(!shared.reload_config_from_if_changed(&path));

        // A broken file keeps the current settings and reports the error.
        fs::write(&path, "not = = toml").unwrap();
        assert!(!shared.reload_config_from_if_changed(&path));
        assert_eq!(shared.config.project_roots, vec!["/tmp/projects".to_string()]);
        assert!(shared.status_message.as_deref().unwrap_or("").contains("Config not reloaded"));

        // Fixing the file reloads it and clears the error.
        external.project_roots.push("/tmp/more".into());
        external.save_to(&path).unwrap();
        assert!(shared.reload_config_from_if_changed(&path));
        assert_eq!(shared.config.project_roots.len(), 2);
        assert!(shared.status_message.is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
