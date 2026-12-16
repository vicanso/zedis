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

//! Compact database switcher in the key-tree header, shared DB label helpers
//! for the status bar, and the "Other database…" dialog for servers where
//! `CONFIG GET databases` is unavailable.

use crate::connection::{ServerDb, dbsize};
use crate::helpers::{get_mono_font_family, group_thousands};
use crate::states::{
    RedisKeySpaceStats, ServerEvent, ZedisGlobalStore, ZedisServerState, dialog_button_props, i18n_common,
    i18n_key_tree,
};
use gpui::{
    App, AppContext, Context, DismissEvent, Entity, MouseButton, Pixels, SharedString, Subscription, Task, Window, div,
    prelude::*, rems,
};
use gpui_kit::TestSupportExt;
use gpui_kit::component::{
    ActiveTheme, IndexPath, Sizable, WindowExt, h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    select::{Select, SelectEvent, SelectItem, SelectState},
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex,
};
use rust_i18n::t;
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use zedis_ui::ZedisDialog;

pub(crate) const KEY_TREE_DB_SELECT_ID: &str = "zedis-key-tree-db-select";
const DB_LABEL_COL_REMS: f32 = 3.5;
const DB_MENU_CHAR_REMS: f32 = 0.56;
const DB_OTHER_MIN_REMS: f32 = 13.5;

/// Selected value in the key-tree database dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::views) enum DbOptionValue {
    Db(usize),
    Other,
}

/// A row rendered inside the database switcher `Select`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::views) struct DbSelectItem {
    pub label: SharedString,
    pub value: DbOptionValue,
    pub keys: Option<u64>,
}

impl SelectItem for DbSelectItem {
    type Value = DbOptionValue;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }

    fn render(&self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        match self.value {
            DbOptionValue::Db(_) => {
                let keys = self.keys.unwrap_or(0);
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(div().min_w(rems(DB_LABEL_COL_REMS)).child(self.label.clone()))
                    .when(keys > 0, |this| {
                        this.child(
                            Label::new(group_thousands(keys))
                                .text_xs()
                                .font_family(get_mono_font_family())
                                .text_color(cx.theme().muted_foreground),
                        )
                    })
                    .into_any_element()
            }
            DbOptionValue::Other => h_flex()
                .w_full()
                .items_center()
                .child(self.label.clone())
                .into_any_element(),
        }
    }
}

/// Parse `"db0"` → `Some(0)`, ignoring anything that isn't a non-negative `dbN` line.
pub(in crate::views) fn parse_keyspace_db_index(name: &str) -> Option<usize> {
    name.strip_prefix("db").and_then(|s| s.parse::<usize>().ok())
}

/// Map `INFO keyspace` entries onto a sparse `db -> keys` table.
pub(in crate::views) fn keyspace_counts_map(keyspace: &HashMap<String, RedisKeySpaceStats>) -> HashMap<usize, u64> {
    let mut counts = HashMap::new();
    for (name, stats) in keyspace {
        if let Some(db) = parse_keyspace_db_index(name) {
            counts.insert(db, stats.keys);
        }
    }
    counts
}

/// Whether the database switcher should appear for this connection.
///
/// Hidden when disconnected (`databases == 0`), on single-DB servers whose
/// count is known (`databases <= 1 && databases_known`), and on single-DB
/// Redis Clusters (even when `CONFIG` is blocked). Kept visible for Valkey 9
/// multi-DB clusters (`databases > 1`) and on non-cluster fallback servers
/// (`!databases_known`) so `"Other database…"` remains reachable.
pub(in crate::views) fn should_show_db_switcher(databases: usize, databases_known: bool, is_cluster: bool) -> bool {
    databases > 0 && (databases > 1 || (!is_cluster && !databases_known))
}

/// Ordered database indices offered in the switcher and command palette.
///
/// When `databases_known`, every index `0..databases` (plus `current_db` if
/// outside it) is listed. Otherwise only `db0`, `current_db`, and databases
/// observed in `INFO keyspace` are shown.
pub(in crate::views) fn selectable_db_indices(
    databases: usize,
    databases_known: bool,
    current_db: usize,
    keyspace: Option<&HashMap<String, RedisKeySpaceStats>>,
) -> Vec<usize> {
    if databases == 0 {
        return Vec::new();
    }
    let mut indices = BTreeSet::new();
    if databases_known {
        indices.extend(0..databases);
        indices.insert(current_db);
    } else {
        indices.insert(0);
        indices.insert(current_db);
        if let Some(keyspace) = keyspace {
            for name in keyspace.keys() {
                if let Some(db) = parse_keyspace_db_index(name) {
                    indices.insert(db);
                }
            }
        }
    }
    indices.into_iter().collect()
}

/// Format a compact key-tree database trigger/row label (`db0`, `db1`, …).
pub(in crate::views) fn format_db_label(db: usize) -> SharedString {
    format!("db{db}").into()
}

/// Build the `SelectItem` list for the key-tree database switcher.
pub(in crate::views) fn build_db_select_items(
    databases: usize,
    databases_known: bool,
    current_db: usize,
    keyspace: Option<&HashMap<String, RedisKeySpaceStats>>,
    include_other: bool,
    cx: &App,
) -> Vec<DbSelectItem> {
    let counts = keyspace.map(keyspace_counts_map).unwrap_or_default();
    let mut items: Vec<DbSelectItem> = selectable_db_indices(databases, databases_known, current_db, keyspace)
        .into_iter()
        .map(|db| DbSelectItem {
            label: format_db_label(db),
            value: DbOptionValue::Db(db),
            keys: Some(counts.get(&db).copied().unwrap_or(0)),
        })
        .collect();
    if include_other && !databases_known && !items.is_empty() {
        items.push(DbSelectItem {
            label: i18n_key_tree(cx, "other_database"),
            value: DbOptionValue::Other,
            keys: None,
        });
    }
    items
}

/// Synchronize the select control to show `db` as its active item.
///
/// Only updates when the committed choice differs so periodic 2-second key-count
/// refreshes never yank the user's highlighted cursor inside an open menu.
pub(in crate::views) fn commit_selected_db(
    state: &mut SelectState<Vec<DbSelectItem>>,
    db: usize,
    window: &mut Window,
    cx: &mut Context<SelectState<Vec<DbSelectItem>>>,
) {
    let target = DbOptionValue::Db(db);
    if state.selected_value() != Some(&target) {
        state.set_selected_value(&target, window, cx);
    }
}

/// Font-scaled width for the DB dropdown popup so key counts and `"Other database…"` fit.
pub(in crate::views) fn db_menu_width(window: &Window, max_keys: u64, has_other: bool) -> Pixels {
    // px_2 row padding (1.0 rem) + label column + gap to the check icon
    // (0.25 rem) + xsmall check icon (~1.0 rem) + rounding slack (0.25 rem).
    let mut width_rems = 1.0 + DB_LABEL_COL_REMS + 0.25 + 1.0 + 0.25;
    if max_keys > 0 {
        width_rems += 0.75 + group_thousands(max_keys).len() as f32 * DB_MENU_CHAR_REMS;
    }
    if has_other {
        width_rems = width_rems.max(DB_OTHER_MIN_REMS);
    }
    rems(width_rems).to_pixels(window.rem_size())
}

fn parse_db_index(raw: &str) -> Option<usize> {
    raw.trim().parse::<usize>().ok()
}

/// Body entity for `"Other database…"` / `"Switch database…"`.
struct SwitchDbForm {
    server_state: Entity<ZedisServerState>,
    db_input: Entity<InputState>,
    submitting: bool,
    error: Option<SharedString>,
    closed: Rc<Cell<bool>>,
    _task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SwitchDbForm {
    fn new(
        server_state: Entity<ZedisServerState>,
        closed: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let db_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_key_tree(cx, "switch_db_placeholder")));
        let sub = cx.subscribe_in(
            &db_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.submit(window, cx);
                }
                _ => {}
            },
        );
        Self {
            server_state,
            db_input,
            submitting: false,
            error: None,
            closed,
            _task: None,
            _subscriptions: vec![sub],
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closed.get() {
            return true;
        }
        if self.submitting {
            return false;
        }
        let raw = self.db_input.read(cx).value();
        let Some(target_db) = parse_db_index(raw.as_ref()) else {
            self.error = Some(i18n_key_tree(cx, "switch_db_invalid"));
            cx.notify();
            return false;
        };

        let server = self.server_state.read(cx);
        let server_id = server.server_id().to_string();
        let current_db = server.db();
        if server_id.is_empty() {
            self.closed.set(true);
            return true;
        }
        if target_db == current_db {
            self.closed.set(true);
            window.close_dialog(cx);
            return true;
        }

        self.error = None;
        self.submitting = true;
        cx.notify();

        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = dbsize(&ServerDb::new(server_id.as_str(), target_db)).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.submitting = false;
                if this.closed.get() {
                    return;
                }
                match result {
                    Ok(_) => {
                        this.closed.set(true);
                        window.close_dialog(cx);
                        let store = cx.global::<ZedisGlobalStore>().state();
                        store.update(cx, |state, cx| state.set_selected_server((server_id, target_db), cx));
                    }
                    Err(err) => {
                        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                        let message = t!(
                            "key_tree.switch_db_failed",
                            db = target_db,
                            error = err.to_string(),
                            locale = locale
                        );
                        this.error = Some(message.into());
                        cx.notify();
                    }
                }
            });
        }));
        false
    }
}

impl Render for SwitchDbForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut content = v_flex()
            .gap_2()
            .w_full()
            .child(Label::new(i18n_key_tree(cx, "switch_db_label")).text_sm())
            .child(Input::new(&self.db_input).disabled(self.submitting));

        if self.submitting {
            content = content.child(h_flex().gap_2().items_center().child(Spinner::new().small()));
        }
        if let Some(error) = &self.error {
            content = content.child(Label::new(error.clone()).text_xs().text_color(cx.theme().danger));
        }
        content
    }
}

/// Open the manual database index prompt ("Other database…").
///
/// Validates the entered DB via `dbsize(&ServerDb)` before switching the active
/// server selection so an out-of-range `SELECT` error displays inline without
/// dropping the open workspace.
pub(in crate::views) fn open_switch_db_dialog(
    server_state: Entity<ZedisServerState>,
    window: &mut Window,
    cx: &mut App,
) {
    let closed = Rc::new(Cell::new(false));
    let closed_on_cancel = closed.clone();
    let form = cx.new(|cx| SwitchDbForm::new(server_state, closed, window, cx));
    let body = form.clone();
    let field = form.read(cx).db_input.clone();
    let confirm_label = i18n_key_tree(cx, "switch_db_confirm");
    let cancel_label = i18n_common(cx, "cancel");

    ZedisDialog::new(i18n_key_tree(cx, "switch_db_title"))
        .w(window.rem_size() * 22.0)
        .ok_text(confirm_label.clone())
        .cancel_text(cancel_label.clone())
        .button_props(dialog_button_props(cx).ok_text(confirm_label).cancel_text(cancel_label))
        .child(move || body.clone())
        .on_ok(move |_, window, cx| form.update(cx, |this, cx| this.submit(window, cx)))
        .on_close(move |_, _, _| closed_on_cancel.set(true))
        .open(window, cx);
    field.update(cx, |field, cx| field.focus(window, cx));
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SyncedDbSnapshot {
    server_id: SharedString,
    db: usize,
    databases: usize,
    databases_known: bool,
    is_cluster: bool,
    counts: Vec<(usize, u64)>,
}

#[cfg(test)]
#[derive(Clone)]
pub(super) struct TestDbOverride {
    pub server_id: SharedString,
    pub db: usize,
    pub databases: usize,
    pub databases_known: bool,
    pub is_cluster: bool,
    pub keyspace: HashMap<String, RedisKeySpaceStats>,
}

/// Compact header database `Select` rendered at the leading edge of the key-tree toolbar.
pub(super) struct KeyTreeDbSelect {
    server_state: Entity<ZedisServerState>,
    select_state: Entity<SelectState<Vec<DbSelectItem>>>,
    synced: Option<SyncedDbSnapshot>,
    menu_open: bool,
    needs_sync: bool,
    #[cfg(test)]
    test_override: Option<TestDbOverride>,
    _subscriptions: Vec<Subscription>,
}

impl KeyTreeDbSelect {
    pub(super) fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let select_state = cx.new(|cx| SelectState::new(vec![], Some(IndexPath::new(0)), window, cx));
        let mut subscriptions = Vec::with_capacity(3);

        subscriptions.push(cx.subscribe(&server_state, |this, _, event, cx| {
            if matches!(
                event,
                ServerEvent::ServerSelected(_) | ServerEvent::ServerInfoUpdated | ServerEvent::ServerRedisInfoUpdated
            ) {
                this.needs_sync = true;
                cx.notify();
            }
        }));

        subscriptions.push(cx.subscribe_in(
            &select_state,
            window,
            |this, state, event: &SelectEvent<Vec<DbSelectItem>>, window, cx| {
                this.menu_open = false;
                let SelectEvent::Confirm(value) = event;
                match value {
                    Some(DbOptionValue::Db(target_db)) => {
                        let (server_id, current_db) = this.current_server_and_db(cx);
                        if !server_id.is_empty() && *target_db != current_db {
                            let store = cx.global::<ZedisGlobalStore>().state();
                            store.update(cx, |store, cx| {
                                store.set_selected_server((server_id.to_string(), *target_db), cx);
                            });
                        }
                    }
                    Some(DbOptionValue::Other) => {
                        let (_, current_db) = this.current_server_and_db(cx);
                        state.update(cx, |select, cx| commit_selected_db(select, current_db, window, cx));
                        open_switch_db_dialog(this.server_state.clone(), window, cx);
                    }
                    None => {}
                }
            },
        ));

        subscriptions.push(cx.subscribe(&select_state, |this, _, _: &DismissEvent, cx| {
            if this.menu_open {
                this.menu_open = false;
                cx.notify();
            }
        }));

        let mut this = Self {
            server_state,
            select_state,
            synced: None,
            menu_open: false,
            needs_sync: true,
            #[cfg(test)]
            test_override: None,
            _subscriptions: subscriptions,
        };
        this.sync_items(window, cx);
        this
    }

    pub(super) fn should_show(&self, cx: &App) -> bool {
        let (_, _, databases, databases_known, is_cluster) = self.read_server_dims(cx);
        should_show_db_switcher(databases, databases_known, is_cluster)
    }

    #[cfg(test)]
    pub(super) fn seed_for_test(&mut self, data: TestDbOverride, window: &mut Window, cx: &mut Context<Self>) {
        self.test_override = Some(data);
        self.needs_sync = true;
        self.synced = None;
        self.sync_items(window, cx);
        cx.notify();
    }

    fn current_server_and_db(&self, cx: &App) -> (SharedString, usize) {
        #[cfg(test)]
        if let Some(ref ov) = self.test_override {
            return (ov.server_id.clone(), ov.db);
        }
        let server = self.server_state.read(cx);
        (server.server_id().to_string().into(), server.db())
    }

    fn read_server_dims(&self, cx: &App) -> (SharedString, usize, usize, bool, bool) {
        #[cfg(test)]
        if let Some(ref ov) = self.test_override {
            return (
                ov.server_id.clone(),
                ov.db,
                ov.databases,
                ov.databases_known,
                ov.is_cluster,
            );
        }
        let server = self.server_state.read(cx);
        (
            server.server_id().to_string().into(),
            server.db(),
            server.databases(),
            server.databases_known(),
            server.is_cluster(),
        )
    }

    fn sync_items(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.needs_sync = false;
        let (server_id, db, databases, databases_known, is_cluster) = self.read_server_dims(cx);

        #[cfg(test)]
        let test_ks = self.test_override.as_ref().map(|ov| &ov.keyspace);
        #[cfg(test)]
        let keyspace = test_ks.or_else(|| self.server_state.read(cx).redis_info().map(|info| &info.keyspace));
        #[cfg(not(test))]
        let keyspace = self.server_state.read(cx).redis_info().map(|info| &info.keyspace);

        let mut counts: Vec<(usize, u64)> = keyspace
            .map(|ks| keyspace_counts_map(ks).into_iter().collect())
            .unwrap_or_default();
        counts.sort_unstable();

        let snapshot = SyncedDbSnapshot {
            server_id,
            db,
            databases,
            databases_known,
            is_cluster,
            counts,
        };
        if self.synced.as_ref() == Some(&snapshot) {
            return;
        }
        self.synced = Some(snapshot);

        if !should_show_db_switcher(databases, databases_known, is_cluster) {
            return;
        }
        let items = build_db_select_items(databases, databases_known, db, keyspace, true, cx);
        self.select_state.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            commit_selected_db(state, db, window, cx);
        });
    }
}

impl Render for KeyTreeDbSelect {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_sync {
            self.sync_items(window, cx);
        }
        if !self.should_show(cx) {
            return div().into_any_element();
        }
        let (_, _, databases, databases_known, _) = self.read_server_dims(cx);
        let max_keys = self
            .synced
            .as_ref()
            .map(|s| s.counts.iter().map(|(_, count)| *count).max().unwrap_or(0))
            .unwrap_or(0);
        let has_other = !databases_known && databases > 0;
        let tooltip = i18n_key_tree(cx, "db_select_tooltip");
        let menu_open = self.menu_open;
        div()
            .id(KEY_TREE_DB_SELECT_ID)
            .test_support()
            .flex_shrink_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.menu_open = true;
                    cx.notify();
                }),
            )
            .when(!menu_open, |this| {
                this.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .child(
                Select::new(&self.select_state)
                    .px_1p5()
                    .accessibility_label(i18n_key_tree(cx, "db_select_tooltip"))
                    .menu_width(db_menu_width(window, max_keys, has_other)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_ui;
    use crate::views::ZedisKeyTree;
    use gpui::{AnyWindowHandle, Context, Render, TestAppContext, px, size};
    use gpui_kit::base::test_support::texts;
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;

    struct TreeHost {
        tree: Entity<ZedisKeyTree>,
    }

    impl Render for TreeHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(330.)).h(px(600.)).child(self.tree.clone())
        }
    }

    fn open_tree_with_db(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<ZedisKeyTree>) {
        init_ui(cx);
        let server_state = cx.new(|_| ZedisServerState::new());
        let ss = server_state.clone();
        let tree_holder = Rc::new(std::cell::RefCell::new(None));
        let holder = tree_holder.clone();
        let handle = cx.open_window(size(px(960.), px(600.)), move |window, cx| {
            let tree = cx.new(|cx| ZedisKeyTree::new(ss, window, cx));
            *holder.borrow_mut() = Some(tree.clone());
            let host = cx.new(|_| TreeHost { tree });
            Root::new(host, window, cx)
        });
        let tree = tree_holder.borrow().clone().expect("tree created");
        cx.run_until_parked();
        (handle.into(), tree)
    }

    #[gpui::test]
    fn header_db_select_renders_for_multi_db_and_hides_for_single_db_cluster(cx: &mut TestAppContext) {
        let (handle, tree) = open_tree_with_db(cx);
        cx.update(|cx| {
            gpui_kit::component::Theme::update(cx, |theme| {
                theme.font_size = px(crate::helpers::DEFAULT_UI_FONT_SIZE);
            });
        });
        cx.run_until_parked();

        // Standalone 16-DB server: header DB select renders left of keyword filter.
        cx.update_window(handle, |_, window, cx| {
            let db_select = tree.read(cx).db_select.clone();
            db_select.update(cx, |db, cx| {
                db.seed_for_test(
                    TestDbOverride {
                        server_id: "srv-1".into(),
                        db: 0,
                        databases: 16,
                        databases_known: true,
                        is_cluster: false,
                        keyspace: HashMap::from([(
                            "db0".into(),
                            RedisKeySpaceStats {
                                keys: 42,
                                ..Default::default()
                            },
                        )]),
                    },
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            let db_snap = window.find(KEY_TREE_DB_SELECT_ID);
            assert!(
                (db_snap.bounds().size.height.as_f32() - 28.0).abs() < 1.0,
                "db select should render at Medium (28px at 14px rem), got {:?}",
                db_snap.bounds().size
            );
            assert!(
                db_snap.bounds().origin.x < px(100.),
                "db select should sit at the leading edge of the header bar: {:?}",
                db_snap.bounds()
            );
            assert!(
                window
                    .within(KEY_TREE_DB_SELECT_ID)
                    .elements()
                    .iter()
                    .any(|el| el.value() == Some("db0")),
                "active db label should expose db0 as accessible value"
            );
            assert_eq!(
                tree.read(cx).db_select.read(cx).select_state.read(cx).selected_value(),
                Some(&DbOptionValue::Db(0))
            );
        })
        .expect("window open");

        // Single-DB Redis Cluster (even when CONFIG is blocked): stays hidden.
        for known in [true, false] {
            cx.update_window(handle, |_, window, cx| {
                let db_select = tree.read(cx).db_select.clone();
                db_select.update(cx, |db, cx| {
                    db.seed_for_test(
                        TestDbOverride {
                            server_id: "srv-cluster".into(),
                            db: 0,
                            databases: 1,
                            databases_known: known,
                            is_cluster: true,
                            keyspace: HashMap::new(),
                        },
                        window,
                        cx,
                    );
                });
                window.render_frame(cx);
                assert!(
                    window.try_find(KEY_TREE_DB_SELECT_ID).is_none(),
                    "single-DB cluster (known={known}) must hide DB switcher"
                );
            })
            .expect("window open");
        }

        // Valkey 9 multi-DB cluster: remains visible.
        cx.update_window(handle, |_, window, cx| {
            let db_select = tree.read(cx).db_select.clone();
            db_select.update(cx, |db, cx| {
                db.seed_for_test(
                    TestDbOverride {
                        server_id: "srv-valkey9-cluster".into(),
                        db: 2,
                        databases: 16,
                        databases_known: true,
                        is_cluster: true,
                        keyspace: HashMap::new(),
                    },
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            let _ = window.find(KEY_TREE_DB_SELECT_ID);
            assert!(
                window
                    .within(KEY_TREE_DB_SELECT_ID)
                    .elements()
                    .iter()
                    .any(|el| el.value() == Some("db2")),
                "Valkey 9 multi-DB cluster should expose active db2"
            );
        })
        .expect("window open");
    }

    #[gpui::test]
    fn header_db_select_shows_keyspace_dbs_and_other_database_on_fallback(cx: &mut TestAppContext) {
        let (handle, tree) = open_tree_with_db(cx);

        // Fallback count == 1 when CONFIG is blocked and all DBs empty:
        // still renders db0 + "Other database…".
        cx.update_window(handle, |_, window, cx| {
            let db_select = tree.read(cx).db_select.clone();
            db_select.update(cx, |db, cx| {
                db.seed_for_test(
                    TestDbOverride {
                        server_id: "srv-nocfg".into(),
                        db: 0,
                        databases: 1,
                        databases_known: false,
                        is_cluster: false,
                        keyspace: HashMap::new(),
                    },
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            let _ = window.find(KEY_TREE_DB_SELECT_ID);
            let items = build_db_select_items(1, false, 0, None, true, cx);
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].value, DbOptionValue::Db(0));
            assert_eq!(items[1].value, DbOptionValue::Other);
            assert_eq!(items[1].label, i18n_key_tree(cx, "other_database"));
        })
        .expect("window open");

        // Fallback with INFO keyspace seeing db0 and db5 lists both + "Other database…".
        cx.update(|cx| {
            let ks = HashMap::from([
                (
                    "db0".into(),
                    RedisKeySpaceStats {
                        keys: 12,
                        ..Default::default()
                    },
                ),
                (
                    "db5".into(),
                    RedisKeySpaceStats {
                        keys: 3,
                        ..Default::default()
                    },
                ),
            ]);
            let items = build_db_select_items(16, false, 0, Some(&ks), true, cx);
            assert_eq!(items.len(), 3);
            assert_eq!(items[0].value, DbOptionValue::Db(0));
            assert_eq!(items[0].keys, Some(12));
            assert_eq!(items[1].value, DbOptionValue::Db(5));
            assert_eq!(items[1].keys, Some(3));
            assert_eq!(items[2].value, DbOptionValue::Other);
        });
    }

    #[gpui::test]
    fn other_database_dialog_validates_invalid_index_inline(cx: &mut TestAppContext) {
        let (handle, tree) = open_tree_with_db(cx);
        cx.update_window(handle, |_, window, cx| {
            let server_state = tree.read(cx).server_state.clone();
            open_switch_db_dialog(server_state, window, cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            assert!(window.has_active_dialog(cx));
            window.input("-1", cx);
            window.press("enter", cx);
        })
        .expect("window open");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            assert!(
                window.has_active_dialog(cx),
                "invalid DB index must keep Switch database dialog open"
            );
            let expected = i18n_key_tree(cx, "switch_db_invalid");
            assert!(
                texts(window).iter().any(|t| t.text() == expected.as_ref()),
                "inline invalid-index error should be visible in the dialog"
            );
        })
        .expect("window open");
    }

    #[test]
    fn shared_keyspace_and_parse_helpers() {
        assert_eq!(parse_db_index("0"), Some(0));
        assert_eq!(parse_db_index(" 15 "), Some(15));
        assert_eq!(parse_db_index("-1"), None);
        assert_eq!(parse_db_index("abc"), None);
        assert_eq!(parse_db_index(""), None);

        let ks = HashMap::from([
            (
                "db0".into(),
                RedisKeySpaceStats {
                    keys: 10,
                    ..Default::default()
                },
            ),
            (
                "db3".into(),
                RedisKeySpaceStats {
                    keys: 5,
                    ..Default::default()
                },
            ),
            (
                "invalid".into(),
                RedisKeySpaceStats {
                    keys: 99,
                    ..Default::default()
                },
            ),
        ]);
        assert_eq!(keyspace_counts_map(&ks), HashMap::from([(0, 10), (3, 5)]));
        assert!(keyspace_counts_map(&HashMap::new()).is_empty());
        assert_eq!(selectable_db_indices(1, false, 4, Some(&ks)), vec![0, 3, 4]);
    }

    fn db_rows(count: usize) -> Vec<DbSelectItem> {
        (0..count)
            .map(|db| DbSelectItem {
                label: format!("db{db}").into(),
                value: DbOptionValue::Db(db),
                keys: Some(0),
            })
            .collect()
    }

    /// The order the key-tree header builds its database select in: created
    /// empty, told which database is open before the rows arrive, then given
    /// them. Esc puts the list's cursor back on the committed choice, so an
    /// empty one blanked the trigger.
    #[gpui::test]
    fn the_open_database_is_committed_once_the_rows_arrive(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            let select = cx.new(|cx| SelectState::new(Vec::<DbSelectItem>::new(), Some(IndexPath::new(0)), window, cx));
            select.update(cx, |state, cx| {
                state.set_selected_index(Some(IndexPath::new(2)), window, cx);
                state.set_items(db_rows(4), window, cx);
                assert_eq!(state.selected_value(), None, "set_items commits nothing by itself");

                commit_selected_db(state, 2, window, cx);
                assert_eq!(state.selected_value(), Some(&DbOptionValue::Db(2)));
                assert_eq!(state.selected_index(cx), Some(IndexPath::new(2)));

                // New key counts rebuild the rows; the choice stands.
                state.set_items(db_rows(4), window, cx);
                commit_selected_db(state, 2, window, cx);
                assert_eq!(state.selected_value(), Some(&DbOptionValue::Db(2)));
            });
        });
    }
}
