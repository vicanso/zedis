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

//! A page's key export and server-to-server copy: the keys' values read
//! through the bridge and either written into one JSON or CSV document in the
//! tab and downloaded, or copied straight to another server / db via `DUMP`
//! and `RESTORE` (with type-aware re-creation when the target does not read
//! the source's RDB payload version).
//!
//! The desktop exports through the migration window (`migration_window.rs`).
//! What the file destination downloads here is the same `ReadableDocument` the
//! desktop's JSON / CSV export writes, held in memory, so it stops at
//! [`MAX_EXPORT_BYTES`] rather than at whatever the tab can take.

use super::export::{CopyPreset, ExportSource, export_filename_with, export_to_file_global, open_file};
use crate::connection::{
    ConflictMode, ConflictPreview, ImportFormat, ReadLimits, ReadableDocument, ReadableEntry, ReadableWriteStatus,
    RestoreStatus, ServerDb, dump_keys_chunk, get_server, get_servers, parse_readable_entries, preview_key_conflicts,
    read_readable_chunk, restore_or_recreate_chunk, sniff_import_format, write_readable_chunk,
};
use crate::helpers::{PickFailure, PickedFile};
use crate::states::{ZedisGlobalStore, i18n_common, i18n_copy, i18n_migration};
use gpui::{AnyElement, App, Entity, SharedString, Subscription, Task, Window, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    dialog::DialogFooter,
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    progress::Progress,
    radio::RadioGroup,
    scroll::ScrollableElement,
    v_flex,
};
use humansize::{DECIMAL, format_size};
use rust_i18n::t;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zedis_ui::ZedisDialog;

mod import;
mod render;

pub(crate) use import::open_key_import_dialog;

/// Keys read or copied per round trip to the bridge.
const CHUNK_KEYS: usize = 64;
/// The most a download is built up to: the tab holds it whole, and twice
/// over while the browser takes it.
const MAX_EXPORT_BYTES: usize = 64_000_000;
/// Maximum sample conflicting keys shown in the dry-run preview.
const PREVIEW_SAMPLE_LIMIT: usize = 40;

/// Where the keys go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    File,
    Server,
}

/// What a page exports to when downloading a file: the readable forms.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Json,
    Csv,
    CommandScript,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Csv => "csv",
            Format::CommandScript => "redis",
        }
    }
}

enum Phase {
    Idle,
    RunningFile {
        format: Format,
        done: usize,
        total: usize,
    },
    FinishedFile {
        exported: usize,
        bytes: usize,
        /// The document reached [`MAX_EXPORT_BYTES`] before the last key.
        stopped_early: bool,
    },
    RunningCopy {
        done: usize,
        total: usize,
        written: u64,
        skipped: u64,
        failed: u64,
        bytes: u64,
    },
    FinishedCopy {
        written: u64,
        skipped: u64,
        failed: u64,
        bytes: u64,
        cancelled: bool,
    },
    Failed(SharedString),
}

pub struct ZedisKeyExport {
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    source: ExportSource,
    destination: Destination,
    prefix_input_state: Entity<InputState>,
    servers: Vec<(SharedString, SharedString)>,
    target_server_id: Option<SharedString>,
    target_db_input: Entity<InputState>,
    conflict_mode: ConflictMode,
    preview: Option<ConflictPreview>,
    preview_running: bool,
    preview_error: Option<SharedString>,
    cancel: Arc<AtomicBool>,
    phase: Phase,
    /// The export or copy under way; dropped with the dialog, which stops it.
    _task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

struct KeyExportOptions {
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    source: ExportSource,
    preset: Option<CopyPreset>,
}

impl ZedisKeyExport {
    fn new(options: KeyExportOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let KeyExportOptions {
            server_id,
            server_name,
            db,
            keys,
            source,
            preset,
        } = options;
        let prefix_input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_migration(cx, "prefix_filter_placeholder"))
        });
        let servers: Vec<(SharedString, SharedString)> = get_servers()
            .unwrap_or_default()
            .into_iter()
            .map(|s| (s.id.into(), s.name.into()))
            .collect();
        let target_server_id = preset.as_ref().map(|preset| preset.target_id.clone()).or_else(|| {
            servers
                .iter()
                .find(|(id, _)| *id != server_id)
                .or_else(|| servers.first())
                .map(|(id, _)| id.clone())
        });
        let target_db = preset.as_ref().map(|preset| preset.target_db).unwrap_or(db);
        let target_db_input = cx.new(|cx| InputState::new(window, cx).default_value(target_db.to_string()));
        let destination = if preset.is_some() {
            Destination::Server
        } else {
            Destination::File
        };
        let conflict_mode = preset.as_ref().map(|preset| preset.conflict).unwrap_or_default();

        let mut subs = Vec::new();
        subs.push(
            cx.subscribe_in(&prefix_input_state, window, |view, _state, event, _window, cx| {
                if let InputEvent::Change = event {
                    view.drop_preview();
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe_in(&target_db_input, window, |view, _state, event, _window, cx| {
                if let InputEvent::Change = event {
                    view.drop_preview();
                    cx.notify();
                }
            }),
        );

        Self {
            server_id,
            server_name,
            db,
            keys,
            source,
            destination,
            prefix_input_state,
            servers,
            target_server_id,
            target_db_input,
            conflict_mode,
            preview: None,
            preview_running: false,
            preview_error: None,
            cancel: Arc::new(AtomicBool::new(false)),
            phase: Phase::Idle,
            _task: None,
            _subs: subs,
        }
    }

    fn is_running(&self) -> bool {
        matches!(self.phase, Phase::RunningFile { .. } | Phase::RunningCopy { .. })
    }

    fn target_db(&self, cx: &App) -> usize {
        self.target_db_input.read(cx).value().trim().parse().unwrap_or(0)
    }

    fn target_is_source(&self, cx: &App) -> bool {
        self.target_server_id.as_ref() == Some(&self.server_id) && self.target_db(cx) == self.db
    }

    fn export_keys<'a>(&'a self, cx: &App) -> impl Iterator<Item = &'a SharedString> + use<'a> {
        let prefix = self.prefix_input_state.read(cx).value().trim().to_string();
        self.keys.iter().filter(move |key| key.starts_with(prefix.as_str()))
    }

    fn filtered_keys(&self, cx: &App) -> Vec<String> {
        self.export_keys(cx).map(ToString::to_string).collect()
    }

    fn drop_preview(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.preview_running = false;
        self.preview = None;
        self.preview_error = None;
    }

    fn set_destination(&mut self, destination: Destination, cx: &mut Context<Self>) {
        if self.destination == destination || self.is_running() {
            return;
        }
        self.destination = destination;
        self.drop_preview();
        self.phase = Phase::Idle;
        cx.notify();
    }

    fn select_target(&mut self, id: SharedString, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        self.target_server_id = Some(id);
        self.drop_preview();
        cx.notify();
    }

    fn start_file_export(&mut self, format: Format, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        let keys = self.filtered_keys(cx);
        if keys.is_empty() {
            return;
        }
        let total = keys.len();
        let at = ServerDb::new(self.server_id.as_str(), self.db);
        let file_name = export_filename_with(&format!("{}-db{}", self.server_name, self.db), format.extension());
        let success = i18n_migration(cx, "export_title");
        let failure = i18n_migration(cx, "phase_failed");
        self.phase = Phase::RunningFile { format, done: 0, total };
        cx.notify();
        self._task = Some(cx.spawn(async move |this, cx| {
            let mut document = match format {
                Format::Json => ReadableDocument::json(),
                Format::Csv => ReadableDocument::csv(),
                Format::CommandScript => ReadableDocument::redis(),
            };
            let mut stopped_early = false;
            let mut done = 0;
            'chunks: for chunk in keys.chunks(CHUNK_KEYS) {
                let entries = match read_readable_chunk(&at, chunk, ReadLimits::default()).await {
                    Ok(entries) => entries,
                    Err(e) => {
                        let _ = this.update(cx, |view, cx| {
                            view.phase = Phase::Failed(e.to_string().into());
                            cx.notify();
                        });
                        return;
                    }
                };
                for entry in &entries {
                    if !document.push(entry, MAX_EXPORT_BYTES) {
                        stopped_early = true;
                        break 'chunks;
                    }
                }
                done += chunk.len();
                let progressed = this.update(cx, |view, cx| {
                    view.phase = Phase::RunningFile { format, done, total };
                    cx.notify();
                });
                if progressed.is_err() {
                    return;
                }
            }
            let exported = document.entries();
            let text = document.finish();
            let bytes = text.len();
            let _ = this.update(cx, |view, cx| {
                export_to_file_global(cx, text.into_bytes(), &file_name, success, failure);
                view.phase = Phase::FinishedFile {
                    exported,
                    bytes,
                    stopped_early,
                };
                cx.notify();
            });
        }));
    }

    fn preview_copy(&mut self, cx: &mut Context<Self>) {
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        if self.is_running() || self.preview_running || self.target_is_source(cx) {
            return;
        }
        let keys = self.filtered_keys(cx);
        if keys.is_empty() {
            return;
        }
        let target_id = target_id.to_string();
        let target_db = self.target_db(cx);
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let superseded = cancel.clone();
        self.preview_running = true;
        self.preview_error = None;
        self.preview = None;
        cx.notify();

        self._task = Some(cx.spawn(async move |this, cx| {
            let result = preview_key_conflicts(&target_id, target_db, &keys, PREVIEW_SAMPLE_LIMIT, &cancel).await;
            let _ = this.update(cx, |view, cx| {
                if superseded.load(Ordering::Acquire) && !result.as_ref().is_ok_and(|p| p.cancelled) {
                    return;
                }
                view.preview_running = false;
                match result {
                    Ok(preview) => {
                        view.preview = Some(preview);
                        view.preview_error = None;
                    }
                    Err(e) => {
                        view.preview = None;
                        view.preview_error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    fn start_copy(&mut self, cx: &mut Context<Self>) {
        let Some(target_id) = self.target_server_id.clone() else {
            return;
        };
        if self.is_running() || self.target_is_source(cx) {
            return;
        }
        let keys = self.filtered_keys(cx);
        if keys.is_empty() {
            return;
        }
        self.drop_preview();
        let total = keys.len();
        let src = ServerDb::new(self.server_id.as_str(), self.db);
        let dst = ServerDb::new(target_id.as_str(), self.target_db(cx));
        let conflict = self.conflict_mode;
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        self.phase = Phase::RunningCopy {
            done: 0,
            total,
            written: 0,
            skipped: 0,
            failed: 0,
            bytes: 0,
        };
        cx.notify();

        self._task = Some(cx.spawn(async move |this, cx| {
            let mut done = 0usize;
            let mut written = 0u64;
            let mut skipped = 0u64;
            let mut failed = 0u64;
            let mut bytes = 0u64;

            for chunk in keys.chunks(CHUNK_KEYS) {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                let entries = match dump_keys_chunk(&src, chunk).await {
                    Ok(entries) => entries,
                    Err(e) => {
                        let _ = this.update(cx, |view, cx| {
                            view.phase = Phase::Failed(e.to_string().into());
                            cx.notify();
                        });
                        return;
                    }
                };
                let missing = chunk.len().saturating_sub(entries.len()) as u64;
                skipped += missing;

                if !entries.is_empty() {
                    let statuses = match restore_or_recreate_chunk(&src, &dst, &entries, conflict).await {
                        Ok(statuses) => statuses,
                        Err(e) => {
                            let _ = this.update(cx, |view, cx| {
                                view.phase = Phase::Failed(e.to_string().into());
                                cx.notify();
                            });
                            return;
                        }
                    };
                    for (entry, status) in entries.iter().zip(statuses.iter()) {
                        let size = entry.payload.len() as u64;
                        match status {
                            RestoreStatus::Written | RestoreStatus::Recreated => {
                                written += 1;
                                bytes += size;
                            }
                            RestoreStatus::Skipped => {
                                skipped += 1;
                            }
                            RestoreStatus::Failed(_) => {
                                failed += 1;
                            }
                        }
                    }
                }

                done += chunk.len();
                let progressed = this.update(cx, |view, cx| {
                    view.phase = Phase::RunningCopy {
                        done,
                        total,
                        written,
                        skipped,
                        failed,
                        bytes,
                    };
                    cx.notify();
                });
                if progressed.is_err() {
                    return;
                }
            }

            let cancelled = cancel.load(Ordering::Acquire);
            let _ = this.update(cx, |view, cx| {
                view.phase = Phase::FinishedCopy {
                    written,
                    skipped,
                    failed,
                    bytes,
                    cancelled,
                };
                cx.notify();
            });
        }));
    }

    /// "Source: server / db / N keys", and whether that is the database or
    /// what the tree has scanned so far.
    fn summary(&self, cx: &App) -> SharedString {
        let mut summary = i18n_migration(cx, "source_summary")
            .replace("{server}", &self.server_name)
            .replace("{db}", &self.db.to_string())
            .replace("{count}", &self.keys.len().to_string());
        if self.source == ExportSource::Loaded {
            summary.push_str(" · ");
            summary.push_str(&i18n_migration(cx, "loaded_subset_note"));
        }
        summary.into()
    }

    fn destination_summary(&self, cx: &App) -> Option<SharedString> {
        if self.destination != Destination::Server {
            return None;
        }
        let target_id = self.target_server_id.as_ref()?;
        let name = get_server(target_id)
            .map(|s| s.name)
            .unwrap_or_else(|_| target_id.to_string());
        Some(
            i18n_migration(cx, "destination_summary")
                .replace("{server}", &name)
                .replace("{db}", &self.target_db(cx).to_string())
                .into(),
        )
    }

    fn preview_summary(&self, cx: &App) -> SharedString {
        if self.preview_running {
            i18n_migration(cx, "preview_copy_running")
        } else if let Some(err) = &self.preview_error {
            format!("{}: {err}", i18n_migration(cx, "preview_failed")).into()
        } else if let Some(p) = &self.preview {
            if p.cancelled {
                i18n_migration(cx, "preview_cancelled")
            } else {
                i18n_migration(cx, "preview_copy_summary")
                    .replace("{total}", &p.total.to_string())
                    .replace("{conflicts}", &p.conflicting.to_string())
                    .replace("{free}", &p.free.to_string())
                    .into()
            }
        } else {
            i18n_migration(cx, "preview_copy_idle")
        }
    }

    fn preview_sample(&self) -> Vec<SharedString> {
        self.preview
            .as_ref()
            .map(|p| p.sample_keys.iter().map(|k| SharedString::from(k.clone())).collect())
            .unwrap_or_default()
    }

    fn export_button(&self, format: Format, filtered_count: usize, cx: &mut Context<Self>) -> Button {
        let (id, label) = match format {
            Format::Json => ("key-export-json", i18n_common(cx, "export_json")),
            Format::Csv => ("key-export-csv", i18n_common(cx, "export_csv")),
            Format::CommandScript => ("key-export-redis", i18n_migration(cx, "format_redis_commands")),
        };
        let running_this = matches!(self.phase, Phase::RunningFile { format: running, .. } if running == format);
        Button::new(id)
            .small()
            .outline()
            // The spinner takes the icon's place; without one, loading shows
            // nothing at all.
            .icon(Icon::new(IconName::Download))
            .label(label)
            .loading(running_this)
            .disabled(self.is_running() || filtered_count == 0)
            .on_click(cx.listener(move |this, _, _window, cx| this.start_file_export(format, cx)))
    }
}

fn sample_block(sample_lines: Vec<SharedString>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let long = sample_lines.len() > 5;
    let block = v_flex()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .px_2()
        .py_1()
        .children(sample_lines.into_iter().enumerate().map(|(ix, k)| {
            Label::new(k)
                .id(("export-sample", ix))
                .text_xs()
                .text_color(theme.danger_foreground)
        }));
    if long {
        block.h(px(100.)).overflow_y_scrollbar().into_any_element()
    } else {
        block.into_any_element()
    }
}

fn dialog_close_footer(id: &'static str, close_label: SharedString) -> impl Fn() -> AnyElement + 'static {
    move || {
        DialogFooter::new()
            .child(
                Button::new(id)
                    .outline()
                    .label(close_label.clone())
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .into_any_element()
    }
}

/// Open the export over the page. Closing it stops an export under way.
pub(crate) fn open_key_export_dialog(
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    source: ExportSource,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| {
        ZedisKeyExport::new(
            KeyExportOptions {
                server_id,
                server_name,
                db,
                keys,
                source,
                preset: None,
            },
            window,
            cx,
        )
    });
    ZedisDialog::new(i18n_migration(cx, "export_title"))
        .w(px(580.))
        .footer_child(dialog_close_footer("key-export-close", i18n_common(cx, "close")))
        .child(move || view.clone())
        .open(window, cx);
}

/// Open the export dialog already set to copy `keys` to `preset`'s server / db.
pub(crate) fn open_key_copy_dialog(
    server_id: SharedString,
    server_name: SharedString,
    db: usize,
    keys: Vec<SharedString>,
    preset: CopyPreset,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| {
        ZedisKeyExport::new(
            KeyExportOptions {
                server_id,
                server_name,
                db,
                keys,
                source: ExportSource::Selection,
                preset: Some(preset),
            },
            window,
            cx,
        )
    });
    ZedisDialog::new(i18n_migration(cx, "copy_title"))
        .w(px(580.))
        .footer_child(dialog_close_footer("key-copy-close", i18n_common(cx, "close")))
        .child(move || view.clone())
        .open(window, cx);
}

#[cfg(test)]
mod tests {
    use super::import::{LoadedImportFile, ZedisKeyImport};
    use super::*;
    use crate::connection::{ReadableValue, RedisServer, set_servers_cache};
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AnyWindowHandle, AppContext, Background, Render, Role, TestAppContext, div, size};
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestQueryExt, TestWindowExt};

    struct Host;

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    struct RestoreServers(Vec<RedisServer>);

    impl Drop for RestoreServers {
        fn drop(&mut self) {
            set_servers_cache(std::mem::take(&mut self.0));
        }
    }

    fn setup_servers() -> RestoreServers {
        let prev = get_servers().unwrap_or_default();
        let server = |id: &str| RedisServer {
            id: id.into(),
            name: id.into(),
            host: "127.0.0.1".into(),
            port: 0,
            ..Default::default()
        };
        set_servers_cache(vec![server("kexp-a"), server("kexp-b")]);
        RestoreServers(prev)
    }

    fn open_host_window(cx: &mut TestAppContext) -> AnyWindowHandle {
        cx.open_window(size(px(900.), px(720.)), |window, cx| {
            let host = cx.new(|_| Host);
            Root::new(host, window, cx)
        })
        .into()
    }

    fn frame<T>(cx: &mut TestAppContext, handle: AnyWindowHandle, act: impl FnOnce(&mut Window, &mut App) -> T) -> T {
        let out = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                act(window, cx)
            })
            .expect("the window is open");
        cx.run_until_parked();
        out
    }

    fn primary_button_counts(window: &Window, cx: &App) -> (usize, usize) {
        let enabled_bg: Background = cx.theme().tokens.button_primary.into();
        let disabled_bg: Background = cx.theme().tokens.button_primary.background.opacity(0.15);
        let buttons = window.find_all_by_role(Role::Button);
        let quads = window.painted_quads();
        let scale = window.scale_factor();
        let mut enabled = 0usize;
        let mut disabled = 0usize;
        for btn in buttons {
            let bounds = btn.bounds().scale(scale);
            if quads.iter().any(|q| q.bounds == bounds && q.background == enabled_bg) {
                enabled += 1;
            } else if quads.iter().any(|q| q.bounds == bounds && q.background == disabled_bg) {
                disabled += 1;
            }
        }
        (enabled, disabled)
    }

    #[gpui::test]
    fn key_export_copy_and_import_dialogs_render_at_most_one_primary_cta(cx: &mut TestAppContext) {
        init_ui(cx);
        let _lock = hold_the_server_list();
        let _restore = setup_servers();
        let handle = open_host_window(cx);
        cx.run_until_parked();

        // 1. open_key_export_dialog starts in File mode (0 primary CTAs; Close is outline),
        //    then switching to Server/Copy mode activates one enabled primary CTA.
        frame(cx, handle, |window, cx| {
            open_key_export_dialog(
                "kexp-a".into(),
                "Server A".into(),
                0,
                vec!["user:1".into()],
                ExportSource::Selection,
                window,
                cx,
            );
        });
        frame(cx, handle, |window, cx| {
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert!(window.try_find("key-export-close").is_some());
            assert_eq!(primary_button_counts(window, cx), (0, 0));

            window
                .within("key-export-destination")
                .click(i18n_migration(cx, "destination_server"), cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert_eq!(window.find("key-export-start-copy").disabled(), None);
            assert_eq!(primary_button_counts(window, cx), (1, 0));
            window.click("key-export-close", cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
        });

        // 2. open_key_copy_dialog starts directly in Server/Copy mode with one enabled primary CTA.
        frame(cx, handle, |window, cx| {
            open_key_copy_dialog(
                "kexp-a".into(),
                "Server A".into(),
                0,
                vec!["user:1".into()],
                CopyPreset {
                    target_id: "kexp-b".into(),
                    target_db: 1,
                    conflict: ConflictMode::Skip,
                },
                window,
                cx,
            );
        });
        frame(cx, handle, |window, cx| {
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert!(window.try_find("key-copy-close").is_some());
            assert_eq!(window.find("key-export-start-copy").disabled(), None);
            assert_eq!(primary_button_counts(window, cx), (1, 0));
            window.click("key-copy-close", cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
        });

        // 3. open_key_import_dialog without a chosen file keeps key-import-start disabled
        //    and renders no zedis-dialog-ok button.
        frame(cx, handle, |window, cx| {
            open_key_import_dialog("kexp-a".into(), "Server A".into(), 0, window, cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert!(window.try_find("key-import-close").is_some());
            assert_eq!(window.find("key-import-start").disabled(), Some(true));
            assert_eq!(primary_button_counts(window, cx), (0, 1));
            window.click("key-import-close", cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
        });

        // 4. Import dialog with a loaded file enables key-import-start as the sole primary CTA.
        frame(cx, handle, |window, cx| {
            let view = cx.new(|_| {
                let mut import = ZedisKeyImport::new("kexp-a".into(), "Server A".into(), 0);
                import.chosen_file = Some(LoadedImportFile {
                    name: "keys.json".into(),
                    entries: vec![ReadableEntry {
                        key: "user:1".to_string(),
                        key_type: "string".to_string(),
                        pttl_ms: -1,
                        value: Some(ReadableValue::Text("v1".to_string())),
                        truncated: false,
                    }],
                });
                import
            });
            ZedisDialog::new(i18n_migration(cx, "import_title"))
                .w(px(580.))
                .footer_child(dialog_close_footer("key-import-close", i18n_common(cx, "close")))
                .child(move || view.clone())
                .open(window, cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(window.has_active_dialog(cx));
            assert!(window.try_find("zedis-dialog-ok").is_none());
            assert_eq!(window.find("key-import-start").disabled(), None);
            assert_eq!(primary_button_counts(window, cx), (1, 0));
            window.click("key-import-close", cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
        });
    }
}
