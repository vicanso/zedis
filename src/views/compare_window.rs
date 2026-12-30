// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Compare the keys under a prefix on this connection with the same prefix
//! on another server / db: what is missing on either side, and what is on
//! both but different. The comparison itself is `compare_prefix`; this
//! window is the form, the progress, the three lists, and the hand-off to
//! the copy view for what the target lacks.
//!
//! A window of its own on the desktop; in the browser, which has one canvas
//! per tab, the same view in a dialog over the page ([`open_compare`]).

use crate::connection::{
    CompareOptions, CompareProgress, CompareReport, CompareSide, CompareStage, ConflictMode, KeyDifference,
    compare_prefix, get_servers,
};
use crate::error::Error;
use crate::helpers::channel::{self, recv_coalesced};
use crate::helpers::get_mono_font_family;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{apply_font_fallbacks, with_app_identity};
use crate::states::{PaceDecision, PacedNotifier, ZedisGlobalStore, i18n_common, i18n_compare, i18n_copy};
use crate::views::{CopyPreset, open_key_copy};
use gpui::{
    AnyElement, App, ClipboardItem, Entity, FocusHandle, Focusable, KeyDownEvent, Role, SharedString, Subscription,
    Task, Window, div, prelude::*, px, rems,
};
#[cfg(not(target_family = "wasm"))]
use gpui::{Bounds, TitlebarOptions, WindowBounds, WindowOptions, size};
#[cfg(not(target_family = "wasm"))]
use gpui_kit::component::Root;
use gpui_kit::component::{
    ActiveTheme, Disableable, Selectable, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonGroup, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    notification::Notification,
    spinner::Spinner,
    table::{DataTable, TableState},
    v_flex,
};
use rust_i18n::t;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(test, target_family = "wasm"))]
use zedis_ui::ZedisDialog;
use zedis_ui::{TextColumn, ZedisTextTable};

const WINDOW_WIDTH: f32 = 920.0;
const WINDOW_HEIGHT: f32 = 660.0;
/// Whether the view draws its own title: a window's page does; a dialog has
/// one already.
#[cfg(not(target_family = "wasm"))]
const OWN_TITLE: bool = true;
#[cfg(target_family = "wasm")]
const OWN_TITLE: bool = false;
/// The dialog's title and margins around its body, in the browser.
#[cfg(target_family = "wasm")]
const COMPARE_DIALOG_CHROME: f32 = 160.0;
/// The least the browser's dialog body is given.
#[cfg(target_family = "wasm")]
const COMPARE_DIALOG_MIN_HEIGHT: f32 = 360.0;
/// Keys scanned per side before the report is marked partial.
const DEFAULT_LIMIT: usize = 10_000;
const KEY_WIDTH: f32 = 430.0;
const TYPE_WIDTH: f32 = 110.0;
const DIFFERENCE_WIDTH: f32 = 280.0;

/// The three lists a comparison produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultTab {
    OnlySource,
    OnlyTarget,
    Differing,
}

impl ResultTab {
    const ALL: [ResultTab; 3] = [ResultTab::OnlySource, ResultTab::OnlyTarget, ResultTab::Differing];

    fn index(self) -> usize {
        match self {
            ResultTab::OnlySource => 0,
            ResultTab::OnlyTarget => 1,
            ResultTab::Differing => 2,
        }
    }

    fn label_key(self) -> &'static str {
        match self {
            ResultTab::OnlySource => "tab_only_source",
            ResultTab::OnlyTarget => "tab_only_target",
            ResultTab::Differing => "tab_differing",
        }
    }
}

#[derive(Default)]
enum RunState {
    #[default]
    Idle,
    Running,
    Done,
    Failed(SharedString),
}

pub struct ZedisCompareWindow {
    focus_handle: FocusHandle,
    source_id: SharedString,
    source_name: SharedString,
    source_db: usize,
    /// `(id, name)` of every configured server — the targets.
    servers: Vec<(SharedString, SharedString)>,
    target_server_id: Option<SharedString>,
    target_db_input: Entity<InputState>,
    prefix_input: Entity<InputState>,
    limit_input: Entity<InputState>,
    keyword_input: Entity<InputState>,
    tab: ResultTab,
    state: RunState,
    progress: CompareProgress,
    report: Option<CompareReport>,
    cancel: Arc<AtomicBool>,
    /// One table per list, refilled by every run.
    tables: [Entity<TableState<ZedisTextTable>>; 3],
    pacer: PacedNotifier,
    _run_task: Option<Task<()>>,
    _progress_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl ZedisCompareWindow {
    pub fn new(
        source_id: SharedString,
        source_name: SharedString,
        source_db: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let servers: Vec<(SharedString, SharedString)> = get_servers()
            .unwrap_or_default()
            .into_iter()
            .map(|s| (s.id.into(), s.name.into()))
            .collect();
        let target_server_id = servers
            .iter()
            .find(|(id, _)| *id != source_id)
            .or_else(|| servers.first())
            .map(|(id, _)| id.clone());
        let target_db_input = cx.new(|cx| InputState::new(window, cx).default_value(source_db.to_string()));
        let prefix_input = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_compare(cx, "prefix_placeholder"))
        });
        let limit_input = cx.new(|cx| InputState::new(window, cx).default_value(DEFAULT_LIMIT.to_string()));
        let keyword_input = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_compare(cx, "filter_placeholder"))
        });
        let key_title = i18n_compare(cx, "col_key");
        let type_title = i18n_compare(cx, "col_type");
        let difference_title = i18n_compare(cx, "col_difference");
        let copied = i18n_common(cx, "copied_to_clipboard");
        let copy_tooltip = i18n_common(cx, "copy_cell_tooltip");
        let pair_columns = || {
            vec![
                TextColumn::new("key", key_title.clone(), KEY_WIDTH).sortable(),
                TextColumn::new("type", type_title.clone(), TYPE_WIDTH).sortable(),
            ]
        };
        let mut differing_columns = pair_columns();
        differing_columns.push(TextColumn::new("difference", difference_title, DIFFERENCE_WIDTH).sortable());
        let tables = [
            new_table(pair_columns(), &copied, &copy_tooltip, window, cx),
            new_table(pair_columns(), &copied, &copy_tooltip, window, cx),
            new_table(differing_columns, &copied, &copy_tooltip, window, cx),
        ];
        let mut subs = Vec::new();
        // A report answers for the target it was run against; another
        // database is another question.
        subs.push(
            cx.subscribe_in(&target_db_input, window, |view, _state, event, _window, cx| {
                if let InputEvent::Change = event {
                    view.forget_report(cx);
                }
            }),
        );
        for input in [&prefix_input, &limit_input] {
            subs.push(cx.subscribe_in(input, window, |_view, _state, event, _window, cx| {
                if let InputEvent::Change = event {
                    cx.notify();
                }
            }));
        }
        subs.push(
            cx.subscribe_in(&keyword_input, window, |view, state, event, _window, cx| {
                if let InputEvent::Change = event {
                    let keyword = state.read(cx).value().to_string();
                    for table in &view.tables {
                        table.update(cx, |state, _| state.delegate_mut().set_filter(&keyword));
                    }
                    cx.notify();
                }
            }),
        );
        Self {
            focus_handle,
            source_id,
            source_name,
            source_db,
            servers,
            target_server_id,
            target_db_input,
            prefix_input,
            limit_input,
            keyword_input,
            tab: ResultTab::OnlySource,
            state: RunState::Idle,
            progress: CompareProgress::default(),
            report: None,
            cancel: Arc::new(AtomicBool::new(false)),
            tables,
            pacer: PacedNotifier::default(),
            _run_task: None,
            _progress_task: None,
            _subs: subs,
        }
    }

    fn target_db(&self, cx: &App) -> usize {
        self.target_db_input.read(cx).value().trim().parse().unwrap_or(0)
    }

    /// Pre-populates the target server/db and key prefix, then starts the
    /// comparison immediately (used when jumping from post-copy verification).
    #[cfg(not(target_family = "wasm"))]
    pub fn preset_and_run(
        &mut self,
        target_id: SharedString,
        target_db: usize,
        key_prefix: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.target_server_id = Some(target_id);
        self.target_db_input.update(cx, |input, cx| {
            input.set_value(target_db.to_string(), window, cx);
        });
        self.prefix_input.update(cx, |input, cx| {
            input.set_value(key_prefix, window, cx);
        });
        self.tab = ResultTab::Differing;
        self.run(cx);
    }

    fn target_is_source(&self, cx: &App) -> bool {
        self.target_server_id.as_ref() == Some(&self.source_id) && self.target_db(cx) == self.source_db
    }

    fn is_running(&self) -> bool {
        matches!(self.state, RunState::Running)
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let Some(target_id) = self.target_server_id.clone() else {
            self.state = RunState::Failed(i18n_compare(cx, "no_target"));
            cx.notify();
            return;
        };
        if self.target_is_source(cx) {
            self.state = RunState::Failed(i18n_compare(cx, "same_target"));
            cx.notify();
            return;
        }
        let prefix = self.prefix_input.read(cx).value().trim().to_string();
        let limit: usize = self
            .limit_input
            .read(cx)
            .value()
            .trim()
            .parse()
            .ok()
            .filter(|limit| *limit > 0)
            .unwrap_or(DEFAULT_LIMIT);
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        self.report = None;
        self.progress = CompareProgress::default();
        self.pacer.reset();
        self.state = RunState::Running;
        for table in &self.tables {
            table.update(cx, |state, _| state.delegate_mut().clear());
        }
        cx.notify();

        let source = CompareSide {
            server_id: self.source_id.to_string(),
            db: self.source_db,
        };
        let target = CompareSide {
            server_id: target_id.to_string(),
            db: self.target_db(cx),
        };
        // The target this run answers for, checked again when it lands.
        let run_target = (target.server_id.clone(), target.db);
        let options = CompareOptions { prefix, limit };
        // Progress crosses from the background task on a channel; a
        // foreground task folds it into the view, paced per frame.
        let (tx, rx) = channel::unbounded::<CompareProgress>();
        let task = cx.background_spawn(async move {
            compare_prefix(&source, &target, &options, &cancel, move |progress| {
                let _ = tx.try_send(progress);
            })
            .await
        });
        self._progress_task = Some(cx.spawn(async move |this, cx| {
            let mut updates = Vec::new();
            while recv_coalesced(&rx, &mut updates).await {
                let Some(progress) = updates.pop() else {
                    continue;
                };
                let alive = this.update(cx, |view, cx| {
                    view.progress = progress;
                    if matches!(view.pacer.tick(cx, Self::on_paced_notify), PaceDecision::NotifyNow) {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
        self._run_task = Some(cx.spawn(async move |this, cx| {
            let result: Result<CompareReport, Error> = task.await.map_err(Into::into);
            if let Ok(Some(progress_task)) = this.update(cx, |view, _| view._progress_task.take()) {
                progress_task.await;
            }
            let _ = this.update(cx, |view, cx| {
                view.pacer.flush_now();
                // The form moved on while it ran: this report is for a
                // target the form no longer names, and "Copy to target"
                // would send its keys to the new one.
                let current = view
                    .target_server_id
                    .as_ref()
                    .map(|id| (id.to_string(), view.target_db(cx)));
                if current.as_ref() != Some(&run_target) {
                    view.state = RunState::Idle;
                    cx.notify();
                    return;
                }
                view.finish(result, cx)
            });
        }));
    }

    fn on_paced_notify(&mut self, cx: &mut Context<Self>) {
        self.pacer.flush_now();
        cx.notify();
    }

    fn finish(&mut self, result: Result<CompareReport, Error>, cx: &mut Context<Self>) {
        match result {
            Ok(report) => {
                self.fill_tables(&report, cx);
                let current_empty = match self.tab {
                    ResultTab::OnlySource => report.only_source.is_empty(),
                    ResultTab::OnlyTarget => report.only_target.is_empty(),
                    ResultTab::Differing => report.differing.is_empty(),
                };
                if current_empty {
                    if !report.differing.is_empty() {
                        self.tab = ResultTab::Differing;
                    } else if !report.only_source.is_empty() {
                        self.tab = ResultTab::OnlySource;
                    } else if !report.only_target.is_empty() {
                        self.tab = ResultTab::OnlyTarget;
                    }
                }
                self.report = Some(report);
                self.state = RunState::Done;
            }
            Err(e) => {
                self.state = RunState::Failed(e.to_string().into());
            }
        }
        cx.notify();
    }

    /// Drop the report when what it was run against changes. "Copy to
    /// target" copies the report's keys to the target *in the form*, with
    /// Overwrite: after a compare against A, choosing B left the button up
    /// and copied onto B — a target nobody compared — overwriting its keys.
    /// A compare still running is checked when it lands (`run_target`).
    fn forget_report(&mut self, cx: &mut Context<Self>) {
        if self.report.is_none() {
            return;
        }
        self.report = None;
        for table in &self.tables {
            table.update(cx, |state, _| state.delegate_mut().clear());
        }
        cx.notify();
    }

    fn fill_tables(&mut self, report: &CompareReport, cx: &mut Context<Self>) {
        let keyword = self.keyword_input.read(cx).value().to_string();
        let pair_rows = |pairs: &[(String, String)]| -> Vec<Vec<SharedString>> {
            pairs
                .iter()
                .map(|(key, key_type)| vec![key.clone().into(), key_type.clone().into()])
                .collect()
        };
        let differing_rows: Vec<Vec<SharedString>> = report
            .differing
            .iter()
            .map(|entry| {
                let difference: SharedString = match &entry.difference {
                    KeyDifference::Value => i18n_compare(cx, "diff_value"),
                    KeyDifference::Type { source, target } => {
                        format!("{}: {source} → {target}", i18n_compare(cx, "diff_type")).into()
                    }
                    KeyDifference::Unchecked => i18n_compare(cx, "diff_unchecked"),
                };
                vec![entry.key.clone().into(), entry.key_type.clone().into(), difference]
            })
            .collect();
        let rows = [
            pair_rows(&report.only_source),
            pair_rows(&report.only_target),
            differing_rows,
        ];
        for (table, rows) in self.tables.iter().zip(rows) {
            table.update(cx, |state, _| {
                let delegate = state.delegate_mut();
                delegate.set_rows(rows);
                delegate.set_filter(&keyword);
            });
        }
    }

    /// The keys the target lacks or holds differently — what a copy would
    /// fix. Keys that could not be compared are left alone. Borrowed, so the
    /// copy button's count costs no allocation per repaint; it used to build
    /// every one of up to 20,000 names just to count them.
    fn target_keys(&self) -> impl Iterator<Item = &str> + '_ {
        self.report.iter().flat_map(keys_to_copy)
    }

    /// The visible keys of the open list, one per line.
    fn copy_key_names(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let table = &self.tables[self.tab.index()];
        let names: Vec<String> = table
            .read(cx)
            .delegate()
            .visible_rows()
            .into_iter()
            .filter_map(|row| row.first().map(|key| key.to_string()))
            .collect();
        if names.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(names.join("\n")));
        window.push_notification(Notification::success(i18n_common(cx, "copied_to_clipboard")), cx);
    }

    fn status_text(&self, cx: &App) -> SharedString {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        match &self.state {
            RunState::Idle => i18n_compare(cx, "idle_hint"),
            RunState::Running => match self.progress.stage {
                CompareStage::ScanningSource => t!(
                    "compare.stage_scan_source",
                    count = self.progress.source_keys,
                    locale = &locale
                )
                .to_string()
                .into(),
                CompareStage::ScanningTarget => t!(
                    "compare.stage_scan_target",
                    count = self.progress.target_keys,
                    locale = &locale
                )
                .to_string()
                .into(),
                CompareStage::Comparing => t!(
                    "compare.stage_comparing",
                    done = self.progress.compared,
                    total = self.progress.to_compare,
                    locale = &locale
                )
                .to_string()
                .into(),
            },
            RunState::Done => {
                let Some(report) = &self.report else {
                    return SharedString::default();
                };
                let mut text = t!(
                    "compare.summary",
                    same = report.same,
                    only_source = report.only_source.len(),
                    only_target = report.only_target.len(),
                    differing = report.differing.len(),
                    locale = &locale
                )
                .to_string();
                if report.cancelled {
                    text.push_str(" · ");
                    text.push_str(&i18n_compare(cx, "cancelled"));
                }
                text.into()
            }
            RunState::Failed(message) => format!("{}: {message}", i18n_compare(cx, "failed")).into(),
        }
    }

    /// The scan hit the limit on a side: say which, so the lists are read as
    /// partial.
    fn capped_note(&self, cx: &App) -> Option<SharedString> {
        let report = self.report.as_ref()?;
        let side = match (report.source_capped, report.target_capped) {
            (false, false) => return None,
            (true, false) => i18n_compare(cx, "side_source"),
            (false, true) => i18n_compare(cx, "side_target"),
            (true, true) => i18n_compare(cx, "side_both"),
        };
        Some(i18n_compare(cx, "capped_note").replace("{side}", &side).into())
    }

    fn handle_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        close_compare(window, cx);
    }

    /// [`Self::target_keys`], owned — what the copy view is opened with.
    fn keys_for_target(&self) -> Vec<SharedString> {
        self.target_keys()
            .map(|key| SharedString::from(key.to_string()))
            .collect()
    }

    fn open_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        let keys = self.keys_for_target();
        if keys.is_empty() {
            return;
        }
        prepare_copy_handoff(window, cx);
        open_key_copy(
            self.source_id.clone(),
            self.source_name.clone(),
            self.source_db,
            keys,
            CopyPreset {
                target_id,
                target_db: self.target_db(cx),
                // The differing keys exist on the target: a copy that skipped
                // them would change nothing.
                conflict: ConflictMode::Overwrite,
            },
            window,
            cx,
        );
    }

    /// The footer's "Copy to target (n)".
    fn copy_to_target_button(&self, copy_keys: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(
            Button::new("compare-copy-to-target")
                .when_else(copy_keys > 0, |b| b.primary(), |b| b.outline())
                .disabled(copy_keys == 0)
                .label(format!("{} ({copy_keys})", i18n_compare(cx, "copy_to_target")))
                .tooltip(i18n_compare(cx, "copy_to_target_hint"))
                .on_click(cx.listener(|this, _, window, cx| this.open_copy(window, cx)))
                .into_any_element(),
        )
    }
}

/// Desktop keeps the Compare window open alongside the independent Copy window;
/// the browser closes the Compare dialog before opening Copy so modal dialogs
/// never stack (ADR 9).
#[cfg(not(target_family = "wasm"))]
fn prepare_copy_handoff(_window: &mut Window, _cx: &mut App) {}

#[cfg(target_family = "wasm")]
fn prepare_copy_handoff(window: &mut Window, cx: &mut App) {
    window.close_dialog(cx);
}

/// Close the comparison: its window on the desktop…
#[cfg(not(target_family = "wasm"))]
fn close_compare(window: &mut Window, _cx: &mut App) {
    window.remove_window();
}
/// …its dialog in the browser, where the window is the page's own.
#[cfg(target_family = "wasm")]
fn close_compare(window: &mut Window, cx: &mut App) {
    window.close_dialog(cx);
}

impl Focusable for ZedisCompareWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ZedisCompareWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(font_size) = cx.global::<ZedisGlobalStore>().read(cx).font_rem_px() {
            window.set_rem_size(font_size);
        }
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let is_running = self.is_running();
        let target_is_source = self.target_is_source(cx);
        let can_run = !is_running && self.target_server_id.is_some() && !target_is_source;
        let counts = self.report.as_ref().map(|report| {
            [
                report.only_source.len(),
                report.only_target.len(),
                report.differing.len(),
            ]
        });
        let copy_keys = self.target_keys().count();
        let is_run_primary = self.report.is_none() || copy_keys == 0;

        let source_line: SharedString = i18n_compare(cx, "source_summary")
            .replace("{server}", &self.source_name)
            .replace("{db}", &self.source_db.to_string())
            .into();
        let header = div()
            .px_6()
            .pt_6()
            // A dialog in the browser carries the title itself.
            .when(OWN_TITLE, |this| {
                this.child(Label::new(i18n_compare(cx, "title")).text_lg().font_semibold())
            })
            .child(div().pt_1().child(Label::new(source_line).text_sm().text_color(muted)));

        let selected = self.target_server_id.clone();
        let mut server_row = h_flex().gap_2().flex_wrap();
        for (id, name) in &self.servers {
            let is_selected = selected.as_ref() == Some(id);
            let id_click = id.clone();
            let button = Button::new(SharedString::from(format!("compare-target-{id}")))
                .outline()
                .small()
                .selected(is_selected)
                .label(name.clone())
                .disabled(is_running);
            server_row = server_row.child(button.on_click(cx.listener(move |this, _, _window, cx| {
                if this.target_server_id.as_ref() != Some(&id_click) {
                    this.forget_report(cx);
                }
                this.target_server_id = Some(id_click.clone());
                cx.notify();
            })));
        }
        let form = v_flex()
            .px_6()
            .pt_4()
            .gap_2()
            .child(Label::new(i18n_copy(cx, "target_server")).text_sm())
            .child(server_row)
            .child(
                h_flex()
                    .gap_4()
                    .items_center()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Label::new(i18n_copy(cx, "target_db")).text_sm())
                            .child(Input::new(&self.target_db_input).w(rems(5.)).disabled(is_running)),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Label::new(i18n_compare(cx, "prefix_label")).text_sm())
                            .child(Input::new(&self.prefix_input).w(rems(16.25)).disabled(is_running)),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Label::new(i18n_compare(cx, "limit_label")).text_sm())
                            .child(Input::new(&self.limit_input).w(rems(6.25)).disabled(is_running)),
                    )
                    .child(
                        Button::new("compare-run")
                            .when_else(is_run_primary, |b| b.primary(), |b| b.outline())
                            .disabled(!can_run)
                            .label(i18n_compare(cx, "run"))
                            .on_click(cx.listener(|this, _, _window, cx| this.run(cx))),
                    ),
            )
            .when(target_is_source, |this| {
                this.child(
                    Label::new(i18n_compare(cx, "same_target"))
                        .text_xs()
                        .text_color(theme.yellow),
                )
            });

        let status = h_flex()
            .px_6()
            .pt_3()
            .gap_2()
            .items_center()
            .when(is_running, |this| this.child(Spinner::new().small().color(muted)))
            .child(Label::new(self.status_text(cx)).text_sm().text_color(muted));
        let capped = self.capped_note(cx).map(|note| {
            div()
                .px_6()
                .pt_1()
                .child(Label::new(note).text_xs().text_color(theme.yellow))
        });

        let tabs = h_flex()
            .px_6()
            .pt_3()
            .gap_3()
            .items_center()
            .child(
                ButtonGroup::new("compare-tabs")
                    .compact()
                    .outline()
                    .children(ResultTab::ALL.into_iter().map(|tab| {
                        let count = counts.map(|counts| counts[tab.index()]);
                        let label = match count {
                            Some(count) => format!("{} ({count})", i18n_compare(cx, tab.label_key())),
                            None => i18n_compare(cx, tab.label_key()).to_string(),
                        };
                        Button::new(("compare-tab", tab.index()))
                            .label(label)
                            .selected(self.tab == tab)
                    }))
                    .on_click(cx.listener(|this, clicks: &Vec<usize>, _window, cx| {
                        if let Some(tab) = clicks.first().and_then(|ix| ResultTab::ALL.get(*ix)) {
                            this.tab = *tab;
                            cx.notify();
                        }
                    })),
            )
            .child(Input::new(&self.keyword_input).w(rems(13.75)));

        let table = self.tables[self.tab.index()].clone();
        let list = v_flex()
            .px_6()
            .pt_2()
            .flex_1()
            .min_h_0()
            .w_full()
            .font_family(get_mono_font_family())
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .child(DataTable::new(&table).bordered(false)),
            );

        let footer = h_flex()
            .gap_2()
            .justify_end()
            .px_6()
            .py_4()
            .child(
                Button::new("compare-close")
                    .ghost()
                    .label(i18n_common(cx, "close"))
                    .on_click(cx.listener(|this, _, window, cx| this.handle_close(window, cx))),
            )
            .when(is_running, |this| {
                this.child(
                    Button::new("compare-cancel")
                        .danger()
                        .label(i18n_common(cx, "cancel"))
                        .on_click(cx.listener(|this, _, _window, _cx| {
                            this.cancel.store(true, Ordering::Release);
                        })),
                )
            })
            .when(!is_running && self.report.is_some(), |this| {
                this.child(
                    Button::new("compare-copy-names")
                        .outline()
                        .label(i18n_compare(cx, "copy_names"))
                        .on_click(cx.listener(|this, _, window, cx| this.copy_key_names(window, cx))),
                )
                .children(self.copy_to_target_button(copy_keys, cx))
            });

        div()
            .id("compare-window")
            .role(Role::Region)
            .size_full()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|_this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    close_compare(window, cx);
                }
            }))
            .child(
                v_flex()
                    .size_full()
                    .child(header)
                    .child(form)
                    .child(status)
                    .children(capped)
                    .child(tabs)
                    .child(list)
                    .child(footer),
            )
    }
}

fn new_table(
    columns: Vec<TextColumn>,
    copied: &SharedString,
    copy_tooltip: &SharedString,
    window: &mut Window,
    cx: &mut Context<ZedisCompareWindow>,
) -> Entity<TableState<ZedisTextTable>> {
    let table = ZedisTextTable::new(columns, copied.clone())
        .copy_tooltip(copy_tooltip.clone())
        .filter_columns(&["key"]);
    cx.new(|cx| TableState::new(table, window, cx))
}

/// Open the comparison with this server / db as the source: a window of its
/// own on the desktop…
#[cfg(not(target_family = "wasm"))]
pub fn open_compare(server_id: SharedString, server_name: SharedString, db: usize, _window: &mut Window, cx: &mut App) {
    open_compare_window(server_id, server_name, db, cx);
}

/// …and in the browser a dialog over the page, which cannot open a second
/// window: the same view, given a definite height to lay its lists out in.
#[cfg(target_family = "wasm")]
pub fn open_compare(server_id: SharedString, server_name: SharedString, db: usize, window: &mut Window, cx: &mut App) {
    // One at a time, like Settings.
    if window.has_active_dialog(cx) {
        return;
    }
    let height = (window.viewport_size().height - px(COMPARE_DIALOG_CHROME))
        .min(px(WINDOW_HEIGHT))
        .max(px(COMPARE_DIALOG_MIN_HEIGHT));
    let view = cx.new(|cx| ZedisCompareWindow::new(server_id, server_name, db, window, cx));
    ZedisDialog::new(i18n_compare(cx, "title"))
        .w(px(WINDOW_WIDTH))
        .child(move || div().w_full().h(height).child(view.clone()).into_any_element())
        .open(window, cx);
}

/// The compare window of the desktop app.
#[cfg(not(target_family = "wasm"))]
fn open_compare_window(server_id: SharedString, server_name: SharedString, db: usize, cx: &mut App) {
    let window_size = size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT));
    let title = i18n_compare(cx, "title");
    let options = with_app_identity(WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, window_size, cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(title),
            ..Default::default()
        }),
        is_resizable: true,
        focus: true,
        ..Default::default()
    });
    cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| ZedisCompareWindow::new(server_id.clone(), server_name.clone(), db, window, cx));
        cx.new(|cx| apply_font_fallbacks(Root::new(view, window, cx)))
    })
    .detach_and_log_err(cx);
}

/// Opens the compare view pre-populated with a specific source, target, and
/// key prefix, and triggers a comparison immediately.
#[cfg(not(target_family = "wasm"))]
pub fn open_compare_for_key(
    source_id: SharedString,
    source_name: SharedString,
    source_db: usize,
    target_id: SharedString,
    target_db: usize,
    key_prefix: SharedString,
    cx: &mut App,
) {
    let window_size = size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT));
    let title = i18n_compare(cx, "title");
    let options = with_app_identity(WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, window_size, cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(title),
            ..Default::default()
        }),
        is_resizable: true,
        focus: true,
        ..Default::default()
    });
    cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| {
            let mut compare = ZedisCompareWindow::new(source_id.clone(), source_name.clone(), source_db, window, cx);
            compare.preset_and_run(target_id.clone(), target_db, key_prefix.clone(), window, cx);
            compare
        });
        cx.new(|cx| apply_font_fallbacks(Root::new(view, window, cx)))
    })
    .detach_and_log_err(cx);
}

/// The keys of `report` a copy to the target would fix: the ones only the
/// source has, and the ones that differ — not those that could not be
/// compared.
fn keys_to_copy(report: &CompareReport) -> impl Iterator<Item = &str> + '_ {
    report.only_source.iter().map(|(key, _)| key.as_str()).chain(
        report
            .differing
            .iter()
            .filter(|entry| !matches!(entry.difference, KeyDifference::Unchecked))
            .map(|entry| entry.key.as_str()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{DifferingKey, RedisServer, set_servers_cache};
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::test_support::{hold_the_server_list, init_ui};
    use crate::views::key_export::open_key_copy_dialog;
    use gpui::{AnyWindowHandle, TestAppContext};
    use gpui_kit::component::Theme;
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn a_copy_fixes_missing_and_differing_keys_but_not_unchecked_ones() {
        let differing = |key: &str, difference| DifferingKey {
            key: key.to_string(),
            key_type: "string".to_string(),
            difference,
        };
        let report = CompareReport {
            only_source: vec![("a".to_string(), "string".to_string())],
            only_target: vec![("z".to_string(), "string".to_string())],
            differing: vec![
                differing("b", KeyDifference::Value),
                differing("c", KeyDifference::Unchecked),
                differing(
                    "d",
                    KeyDifference::Type {
                        source: "hash".to_string(),
                        target: "set".to_string(),
                    },
                ),
            ],
            ..Default::default()
        };
        assert_eq!(keys_to_copy(&report).collect::<Vec<_>>(), ["a", "b", "d"]);
    }

    #[gpui::test]
    fn a_finished_report_offers_copy_to_target_for_missing_and_differing_keys(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let _list = hold_the_server_list();
        let prev = get_servers().unwrap_or_default();
        let server = |id: &str| RedisServer {
            id: id.into(),
            name: id.into(),
            host: "127.0.0.1".into(),
            port: 6379,
            ..Default::default()
        };
        set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

        let mut view = None;
        let handle: AnyWindowHandle = cx
            .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
                let compare = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
                view = Some(compare.clone());
                Root::new(compare, window, cx)
            })
            .into();
        cx.run_until_parked();
        let view = view.expect("compare view built");

        view.update(cx, |compare, cx| {
            compare.finish(
                Ok(CompareReport {
                    only_source: vec![("user:1".to_string(), "string".to_string())],
                    differing: vec![DifferingKey {
                        key: "user:2".to_string(),
                        key_type: "string".to_string(),
                        difference: KeyDifference::Value,
                    }],
                    ..Default::default()
                }),
                cx,
            );
        });
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let (db_id, prefix_id, limit_id, kw_id) = {
                let state = view.read(cx);
                (
                    ("input", state.target_db_input.entity_id()),
                    ("input", state.prefix_input.entity_id()),
                    ("input", state.limit_input.entity_id()),
                    ("input", state.keyword_input.entity_id()),
                )
            };
            let run_bounds = window.find("compare-run").bounds();
            assert_eq!(run_bounds.size.height, px(28.));
            for id in [db_id, prefix_id, limit_id] {
                let b = window.find(id).bounds();
                assert_eq!(b.size.height, px(28.));
                assert!((b.center().y - run_bounds.center().y).abs() < px(1.0));
            }
            let kw_bounds = window.find(kw_id).bounds();
            assert_eq!(kw_bounds.size.height, px(28.));
            for ix in 0..3usize {
                let tab_bounds = window.find(("compare-tab", ix)).bounds();
                assert_eq!(tab_bounds.size.height, px(28.));
                assert!((tab_bounds.center().y - kw_bounds.center().y).abs() < px(1.0));
            }
            assert_eq!(window.find("compare-copy-to-target").disabled(), None);
            assert_eq!(
                window.find("compare-copy-to-target").label(),
                Some(format!("{} (2)", i18n_compare(cx, "copy_to_target")).as_str())
            );
        })
        .expect("window is open");

        view.update(cx, |compare, cx| {
            compare.finish(Ok(CompareReport::default()), cx);
        });
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("compare-copy-to-target").disabled(), Some(true));
        })
        .expect("window is open");

        set_servers_cache(prev);
    }

    #[gpui::test]
    fn a_finished_report_switches_from_an_empty_tab_to_the_first_non_empty_tab(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        let prev = get_servers().unwrap_or_default();
        let server = |id: &str| RedisServer {
            id: id.into(),
            name: id.into(),
            host: "127.0.0.1".into(),
            port: 6379,
            ..Default::default()
        };
        set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

        let mut view = None;
        let handle: AnyWindowHandle = cx
            .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
                let compare = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
                view = Some(compare.clone());
                Root::new(compare, window, cx)
            })
            .into();
        cx.run_until_parked();
        let view = view.expect("compare view built");

        // Starts on OnlySource, which has 0 rows in this report while Differing has 1.
        view.update(cx, |compare, cx| {
            assert_eq!(compare.tab, ResultTab::OnlySource);
            compare.finish(
                Ok(CompareReport {
                    differing: vec![DifferingKey {
                        key: "user:42".to_string(),
                        key_type: "string".to_string(),
                        difference: KeyDifference::Value,
                    }],
                    ..Default::default()
                }),
                cx,
            );
        });
        cx.run_until_parked();

        view.read_with(cx, |compare, cx| {
            assert_eq!(compare.tab, ResultTab::Differing);
            let rows = compare.tables[compare.tab.index()].read(cx).delegate().visible_rows();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0][0].as_ref(), "user:42");
        });

        // When only OnlyTarget has rows and current tab (Differing) is empty, switches to OnlyTarget.
        view.update(cx, |compare, cx| {
            compare.finish(
                Ok(CompareReport {
                    only_target: vec![("target:only".to_string(), "hash".to_string())],
                    ..Default::default()
                }),
                cx,
            );
        });
        cx.run_until_parked();

        view.read_with(cx, |compare, cx| {
            assert_eq!(compare.tab, ResultTab::OnlyTarget);
            let rows = compare.tables[compare.tab.index()].read(cx).delegate().visible_rows();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0][0].as_ref(), "target:only");
        });

        let _ = handle;
        set_servers_cache(prev);
    }

    #[gpui::test]
    fn browser_dialog_compare_closes_before_opening_copy_without_stacking(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        let prev = get_servers().unwrap_or_default();
        let server = |id: &str| RedisServer {
            id: id.into(),
            name: id.into(),
            host: "127.0.0.1".into(),
            port: 6379,
            ..Default::default()
        };
        set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

        struct Host;
        impl Render for Host {
            fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let handle: AnyWindowHandle = cx
            .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
                let host = cx.new(|_| Host);
                Root::new(host, window, cx)
            })
            .into();
        cx.run_until_parked();

        let mut compare_view: Option<Entity<ZedisCompareWindow>> = None;
        cx.update_window(handle, |_, window, cx| {
            let view = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
            view.update(cx, |compare, cx| {
                compare.finish(
                    Ok(CompareReport {
                        only_source: vec![("user:1".to_string(), "string".to_string())],
                        ..Default::default()
                    }),
                    cx,
                );
            });
            compare_view = Some(view.clone());
            ZedisDialog::new(i18n_compare(cx, "title"))
                .w(px(WINDOW_WIDTH))
                .child(move || div().w_full().h(px(480.)).child(view.clone()).into_any_element())
                .open(window, cx);
        })
        .expect("open compare dialog");
        cx.run_until_parked();

        let compare_view = compare_view.expect("compare view");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("compare-copy-to-target").is_some());

            // Simulate the wasm hand-off: close the active Compare dialog first, then open Copy.
            window.close_dialog(cx);
            let (source_id, source_name, source_db, target_id, target_db, keys) =
                compare_view.read_with(cx, |v, cx| {
                    (
                        v.source_id.clone(),
                        v.source_name.clone(),
                        v.source_db,
                        v.target_server_id.clone().expect("target"),
                        v.target_db(cx),
                        v.keys_for_target(),
                    )
                });
            open_key_copy_dialog(
                source_id,
                source_name,
                source_db,
                keys,
                CopyPreset {
                    target_id,
                    target_db,
                    conflict: ConflictMode::Overwrite,
                },
                window,
                cx,
            );
        })
        .expect("handoff to copy dialog");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("compare-copy-to-target").is_none());
            assert!(window.try_find("key-export-start-copy").is_some());
        })
        .expect("verify unstacked copy dialog");

        set_servers_cache(prev);
    }

    #[gpui::test]
    fn toolbar_inputs_scale_with_enlarged_rem_size(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let _list = hold_the_server_list();
        let prev = get_servers().unwrap_or_default();
        let server = |id: &str| RedisServer {
            id: id.into(),
            name: id.into(),
            host: "127.0.0.1".into(),
            port: 6379,
            ..Default::default()
        };
        set_servers_cache(vec![server("cmp-a"), server("cmp-b")]);

        let mut view = None;
        let handle: AnyWindowHandle = cx
            .open_window(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), |window, cx| {
                let compare = cx.new(|cx| ZedisCompareWindow::new("cmp-a".into(), "cmp-a".into(), 0, window, cx));
                view = Some(compare.clone());
                Root::new(compare, window, cx)
            })
            .into();
        cx.run_until_parked();
        let view = view.expect("compare view built");

        let widths_14 = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let state = view.read(cx);
                let ids = [
                    ("input", state.target_db_input.entity_id()),
                    ("input", state.prefix_input.entity_id()),
                    ("input", state.limit_input.entity_id()),
                    ("input", state.keyword_input.entity_id()),
                ];
                ids.map(|id| window.find(id).bounds().size.width)
            })
            .expect("window is open");

        assert_eq!(widths_14[0], px(5. * DEFAULT_UI_FONT_SIZE));
        assert_eq!(widths_14[1], px(16.25 * DEFAULT_UI_FONT_SIZE));
        assert_eq!(widths_14[2], px(6.25 * DEFAULT_UI_FONT_SIZE));
        assert_eq!(widths_14[3], px(13.75 * DEFAULT_UI_FONT_SIZE));

        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(20.)));
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let state = view.read(cx);
            let ids = [
                ("input", state.target_db_input.entity_id()),
                ("input", state.prefix_input.entity_id()),
                ("input", state.limit_input.entity_id()),
                ("input", state.keyword_input.entity_id()),
            ];
            let widths_20 = ids.map(|id| window.find(id).bounds().size.width);
            assert_eq!(widths_20[0], px(5. * 20.));
            assert_eq!(widths_20[1], px(16.25 * 20.));
            assert_eq!(widths_20[2], px(6.25 * 20.));
            assert_eq!(widths_20[3], px(13.75 * 20.));
            for (w14, w20) in widths_14.into_iter().zip(widths_20) {
                assert!(w20 > w14, "input width should grow ({w14:?} -> {w20:?})");
            }
        })
        .expect("window is open");

        set_servers_cache(prev);
    }
}
