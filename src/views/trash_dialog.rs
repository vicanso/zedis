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

//! Recycle-bin dialog for soft-deleted keys.
//!
//! Opened from the status bar's Tools menu. Lists the local trash entries
//! of the active server (all databases) with per-row Restore / Remove.
//! Restore replays the stored `DUMP` payload via `RESTORE`, carrying the
//! TTL the key had when it was deleted; a key that meanwhile exists again
//! on the server fails with a BUSYKEY-specific message.

use crate::connection::{Capability, ServerDb, restore_key};
use crate::db::TrashMeta;
use crate::error::Error;
use crate::helpers::{format_unix_millis_with, get_mono_font_family};
use crate::states::{
    GlobalEvent, NotificationAction, RestoredKey, ZedisGlobalStore, ZedisServerState, i18n_common, i18n_trash,
    trash_store,
};
use gpui::{App, Entity, SharedString, Subscription, Window, div, prelude::*, px};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    scroll::ScrollableElement,
    v_flex,
};
use rust_i18n::t;
use tracing::warn;
use zedis_ui::ZedisDialog;

pub struct ZedisTrashDialog {
    server_id: String,
    /// The active tab's connection, asked whether a restore — a `RESTORE`,
    /// so a write — may run on it now: not on a read-only session or a
    /// locked production entry, where the bin used to write regardless.
    server_state: Entity<ZedisServerState>,
    entries: Vec<TrashMeta>,
    loading: bool,
    /// True while a batch restore runs (disables the restore-all button).
    restoring: bool,
    /// Substring filter over the listed keys.
    filter_state: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

/// What the dialog says about where the bin is: on this machine…
#[cfg(not(target_family = "wasm"))]
const BIN_NOTE: &str = "note";
/// …or on the bridge, for everyone who sees the server.
#[cfg(target_family = "wasm")]
const BIN_NOTE: &str = "note_web";

fn format_deleted_at(ts_ms: i64) -> SharedString {
    format_unix_millis_with(ts_ms, "%m-%d %H:%M")
        .map(SharedString::from)
        .unwrap_or_else(|| "--".into())
}

fn emit_notification(notification: NotificationAction, cx: &mut App) {
    cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
        store.update(cx, |_state, cx| {
            cx.emit(GlobalEvent::Notification(notification));
        });
    });
}

impl ZedisTrashDialog {
    pub fn new(
        server_id: String,
        server_state: Entity<ZedisServerState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter_state = cx.new(|cx| {
            InputState::new(window, cx)
                .clean_on_escape()
                .placeholder(i18n_trash(cx, "filter_placeholder"))
        });
        // Live filtering: re-render on every keystroke.
        let subscription = cx.subscribe(&filter_state, |_this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut this = Self {
            server_id,
            server_state,
            entries: vec![],
            loading: true,
            restoring: false,
            filter_state,
            _subscriptions: vec![subscription],
        };
        this.reload(cx);
        this
    }

    /// Entries matching the current case-insensitive substring filter (all when empty).
    fn filtered_entries(&self, cx: &Context<Self>) -> Vec<TrashMeta> {
        let keyword = self.filter_state.read(cx).value().to_lowercase();
        self.entries
            .iter()
            .filter(|e| keyword.is_empty() || zedis_core::string::fast_contains_ignore_case(&e.key, &keyword))
            .cloned()
            .collect()
    }

    /// Restore every currently-listed (filtered) entry in one background
    /// task: RESTORE with the stored TTL, drop the trash row on success,
    /// then a single aggregated notification + one reload. A key that
    /// meanwhile exists again (BUSYKEY) is counted as skipped, not failed.
    /// Whether this connection may restore: `RESTORE` is a write.
    fn can_restore(&self, cx: &App) -> bool {
        self.server_state.read(cx).can(Capability::ImportKeys)
    }

    fn restore_all(&mut self, cx: &mut Context<Self>) {
        if self.restoring || !self.can_restore(cx) {
            return;
        }
        let ids: Vec<String> = self.filtered_entries(cx).iter().map(|e| e.id.clone()).collect();
        if ids.is_empty() {
            return;
        }
        self.restoring = true;
        let server_id = self.server_id.clone();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        cx.spawn(async move |this, cx| {
            let sid = server_id.clone();
            let (restored, skipped, failed) = cx
                .background_spawn(async move {
                    let mut restored: Vec<RestoredKey> = Vec::new();
                    let mut skipped = 0usize;
                    let mut failed = 0usize;
                    for id in ids {
                        let Ok(Some(entry)) = trash_store::fetch(&sid, &id).await else {
                            failed += 1;
                            continue;
                        };
                        let result = async {
                            let at = ServerDb::new(&*sid, entry.db);
                            restore_key(&at, &entry.key, entry.pttl_ms, &entry.payload).await?;
                            Ok::<(), Error>(())
                        }
                        .await;
                        match result {
                            Ok(()) => {
                                let _ = trash_store::forget(&sid, &id).await;
                                restored.push(RestoredKey {
                                    key: entry.key.into(),
                                    db: entry.db,
                                    pttl_ms: entry.pttl_ms,
                                });
                            }
                            Err(e) if e.to_string().contains("BUSYKEY") => skipped += 1,
                            Err(_) => failed += 1,
                        }
                    }
                    (restored, skipped, failed)
                })
                .await;
            let msg = t!(
                "trash.restore_all_result",
                restored = restored.len(),
                skipped = skipped,
                failed = failed,
                locale = &locale
            );
            let notification = if failed == 0 {
                NotificationAction::new_success(msg.into())
            } else {
                NotificationAction::new_error(msg.into())
            };
            cx.update(|cx| emit_notification(notification, cx));
            let _ = this.update(cx, |state, cx| {
                state.restoring = false;
                state.keys_restored(&restored, cx);
                state.reload(cx);
            });
        })
        .detach();
    }

    /// Refresh the listing off the UI thread; expired rows are purged
    /// first so nothing unrestorable is ever shown.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        let server_id = self.server_id.clone();
        cx.spawn(async move |this, cx| {
            let entries = cx
                .background_spawn(async move {
                    trash_store::list(&server_id).await.unwrap_or_else(|e| {
                        warn!(error = %e, "trash listing unavailable");
                        Vec::new()
                    })
                })
                .await;
            let _ = this.update(cx, |state, cx| {
                state.entries = entries;
                state.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn restore(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.can_restore(cx) {
            return;
        }
        let server_id = self.server_id.clone();
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        cx.spawn(async move |this, cx| {
            let sid = server_id.clone();
            let row_id = id.clone();
            let entry = cx
                .background_spawn(async move { trash_store::fetch(&sid, &row_id).await })
                .await;
            let mut came_back: Vec<RestoredKey> = Vec::new();
            let notification = match entry {
                Ok(Some(entry)) => {
                    let restored = async {
                        let at = ServerDb::new(&*server_id, entry.db);
                        restore_key(&at, &entry.key, entry.pttl_ms, &entry.payload).await?;
                        Ok::<(), Error>(())
                    }
                    .await;
                    match restored {
                        Ok(()) => {
                            let sid = server_id.clone();
                            let row_id = id.clone();
                            let _ = cx
                                .background_spawn(async move { trash_store::forget(&sid, &row_id).await })
                                .await;
                            came_back.push(RestoredKey {
                                key: entry.key.clone().into(),
                                db: entry.db,
                                pttl_ms: entry.pttl_ms,
                            });
                            let msg = t!("trash.restored", key = entry.key, locale = &locale);
                            NotificationAction::new_success(msg.into())
                        }
                        Err(e) => {
                            let message = e.to_string();
                            let msg = if message.contains("BUSYKEY") {
                                t!("trash.restore_exists", key = entry.key, locale = &locale)
                            } else {
                                t!("trash.restore_failed", error = message, locale = &locale)
                            };
                            NotificationAction::new_error(msg.into())
                        }
                    }
                }
                Ok(None) => {
                    let msg = t!("trash.restore_failed", error = "entry not found", locale = &locale);
                    NotificationAction::new_error(msg.into())
                }
                Err(e) => {
                    let msg = t!("trash.restore_failed", error = e.to_string(), locale = &locale);
                    NotificationAction::new_error(msg.into())
                }
            };
            cx.update(|cx| emit_notification(notification, cx));
            let _ = this.update(cx, |state, cx| {
                state.keys_restored(&came_back, cx);
                state.reload(cx);
            });
        })
        .detach();
    }

    /// Tell the connection what came back, so its tree and its count show
    /// it. The bin writes over a connection of its own, and the toast used
    /// to be the only place a restore was visible until the tree was
    /// reloaded by hand.
    fn keys_restored(&self, restored: &[RestoredKey], cx: &mut Context<Self>) {
        if restored.is_empty() {
            return;
        }
        let server_id = self.server_id.clone();
        self.server_state
            .update(cx, |state, cx| state.note_keys_restored(&server_id, restored, cx));
    }

    /// Drop one entry from the bin permanently.
    fn remove(&mut self, id: String, cx: &mut Context<Self>) {
        let server_id = self.server_id.clone();
        cx.spawn(async move |this, cx| {
            let _ = cx
                .background_spawn(async move { trash_store::forget(&server_id, &id).await })
                .await;
            let _ = this.update(cx, |state, cx| state.reload(cx));
        })
        .detach();
    }
}

impl Render for ZedisTrashDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let can_restore = self.can_restore(cx);
        let muted = cx.theme().muted_foreground;

        let entries = self.filtered_entries(cx);
        let deleted_by = i18n_trash(cx, "deleted_by");
        // The 24-hour note is only true while the bin is on. Off, say so
        // here; the empty body then stays a title, or the sentence appears twice.
        let soft_delete = cx.global::<ZedisGlobalStore>().read(cx).soft_delete();
        let note_key = if soft_delete { BIN_NOTE } else { "empty_off" };
        let mut list = v_flex().w_full().gap_2();
        if self.loading {
            list = list.child(Label::new(i18n_common(cx, "loading")).text_sm().text_color(muted));
        } else if entries.is_empty() {
            list = list.child(trash_empty(!self.entries.is_empty(), soft_delete, cx));
        }
        for entry in &entries {
            let restore_id = entry.id.clone();
            let remove_id = entry.id.clone();
            let row_id: SharedString = format!("trash-row-{}", entry.id).into();
            let restore_btn_id: SharedString = format!("trash-restore-{}", entry.id).into();
            let remove_btn_id: SharedString = format!("trash-remove-{}", entry.id).into();
            list = list.child(
                h_flex()
                    .id(row_id)
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(
                                Label::new(entry.key.clone())
                                    .text_sm()
                                    .font_family(get_mono_font_family())
                                    .whitespace_nowrap()
                                    .text_ellipsis(),
                            )
                            .child({
                                let mut meta = format!("DB {} · {}", entry.db, format_deleted_at(entry.deleted_at_ms));
                                // Restore keeps the TTL the key had at deletion.
                                if entry.pttl_ms > 0 {
                                    meta.push_str(&format!(" · TTL {}s", entry.pttl_ms / 1000));
                                }
                                // A shared bin (the bridge's) says whose delete it was.
                                if let Some(by) = &entry.deleted_by {
                                    meta.push_str(" · ");
                                    meta.push_str(&deleted_by.replace("%{account}", by));
                                }
                                Label::new(meta).text_xs().text_color(muted)
                            }),
                    )
                    .child(
                        Button::new(restore_btn_id)
                            .xsmall()
                            .outline()
                            .label(i18n_trash(cx, "restore"))
                            .disabled(!can_restore)
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.restore(restore_id.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new(remove_btn_id)
                            .xsmall()
                            .ghost()
                            .label(i18n_trash(cx, "remove"))
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.remove(remove_id.clone(), cx);
                            })),
                    ),
            );
        }

        v_flex()
            .w_full()
            .gap_3()
            .child(Label::new(i18n_trash(cx, note_key)).text_xs().text_color(muted))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(Input::new(&self.filter_state).flex_1().min_w_0().cleanable(true))
                    .child(
                        Button::new("trash-restore-all")
                            .outline()
                            .label(i18n_trash(cx, "restore_all"))
                            // Spinner replaces the icon — without one, loading
                            // shows no feedback at all (see CLAUDE.md).
                            .icon(Icon::new(IconName::RotateCw))
                            .loading(self.restoring)
                            .disabled(self.restoring || entries.is_empty() || !can_restore)
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.restore_all(cx);
                            })),
                    ),
            )
            // Not `max_h`: `Scrollable` keeps a copy of the caller's size styles
            // on the inner content and its forced `h_auto` doesn't reset `max_h`,
            // so the content itself gets clamped and never scrolls (same pitfall
            // as the update dialog's release notes). Fixed-height viewport only
            // when the list is long enough to need one; short lists stay inline.
            .child(if entries.len() > 7 {
                div()
                    .w_full()
                    .h(px(360.))
                    .child(list)
                    .overflow_y_scrollbar()
                    .into_any_element()
            } else {
                div().w_full().child(list).into_any_element()
            })
    }
}

/// The bin has nothing to list: a filter miss says so, and an empty bin
/// says whether Settings is keeping deleted keys.
fn trash_empty(filtered_miss: bool, soft_delete: bool, cx: &App) -> gpui::AnyElement {
    let muted = cx.theme().muted_foreground;
    if filtered_miss {
        return Empty::new()
            .header(
                EmptyHeader::new().title(
                    EmptyTitle::new().child(Label::new(i18n_trash(cx, "filter_empty")).text_sm().text_color(muted)),
                ),
            )
            .into_any_element();
    }
    let header = EmptyHeader::new()
        .media(
            EmptyMedia::new()
                .with_variant(EmptyMediaVariant::Icon)
                .child(Icon::new(IconName::Inbox)),
        )
        .title(EmptyTitle::new().child(Label::new(i18n_trash(cx, "empty")).font_semibold()));
    // Off: the note above already says the bin is off. On: point at Settings.
    let header = if soft_delete {
        header.description(
            EmptyDescription::new().child(
                Label::new(i18n_trash(cx, "empty_settings"))
                    .text_sm()
                    .text_color(muted)
                    .text_center()
                    .whitespace_normal(),
            ),
        )
    } else {
        header
    };
    div()
        .id("trash-empty")
        .test_support()
        .w_full()
        .child(Empty::new().header(header))
        .into_any_element()
}

/// Open the recycle bin for the active server; no-op when nothing is
/// connected (the Tools menu is only reachable with a live connection).
pub fn open_trash_dialog(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut App) {
    let Some((server_id, _db)) = cx.global::<ZedisGlobalStore>().read(cx).selected_server().cloned() else {
        return;
    };
    let view = cx.new(|cx| ZedisTrashDialog::new(server_id, server_state, window, cx));
    let view_child = view.clone();
    ZedisDialog::new(i18n_trash(cx, "title"))
        .w(px(560.))
        .ok_text(i18n_common(cx, "close"))
        .child(move || view_child.clone())
        .open(window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::test_support::init_ui;
    use gpui::{AppContext, TestAppContext, size};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;

    #[gpui::test]
    fn trash_filter_bar_controls_share_medium_height(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let mut dialog = None;
        let handle = cx.open_window(size(px(600.), px(480.)), |window, cx| {
            let server_state = cx.new(|_| ZedisServerState::default());
            let view = cx.new(|cx| ZedisTrashDialog::new("trash-srv".to_string(), server_state, window, cx));
            dialog = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let dialog = dialog.expect("dialog built");
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let filter_id = ("input", dialog.read(cx).filter_state.entity_id());
            let filter_bounds = window.find(filter_id).bounds();
            let restore_bounds = window.find("trash-restore-all").bounds();
            assert_eq!(filter_bounds.size.height, px(28.));
            assert_eq!(restore_bounds.size.height, px(28.));
            assert!((filter_bounds.center().y - restore_bounds.center().y).abs() < px(1.0));
            assert!(window.find("trash-empty").visible());
            assert!(window.find("trash-empty").bounds().size.height > px(24.));
        })
        .expect("window renders");
    }
}
