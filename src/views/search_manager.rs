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

//! RediSearch browser view.
//!
//! Surfaces the `FT.*` command family in a single panel:
//! * Index picker built from `FT._LIST`
//! * Schema inspector built from `FT.INFO`
//! * Raw query input with schema-derived hint chips
//! * `FT.SEARCH` / `FT.AGGREGATE` toggle, plus per-mode option chips
//!   (LIMIT, RETURN, HIGHLIGHT, GROUPBY, REDUCE)
//! * Tabular result panel
//!
//! State is kept entirely inside the view — there is no separate state
//! entity. This mirrors the ACL Manager, where the panel is short-lived
//! (tied to the route) and re-fetches when the user re-enters it.

use crate::{
    connection::{
        AggregateOptions, AggregateResult, Capability, CreateFieldSpec, CreateIndexOptions, FieldKind, FieldSchema,
        IndexInfo, ReducerFn, ReducerSpec, SearchOptions, SearchResult, ServerDb, SpellingSuggestion, escape_tag_value,
        ft_aggregate, ft_alter_add, ft_create, ft_dropindex, ft_explain, ft_info, ft_list, ft_profile, ft_search,
        ft_spellcheck, ft_tagvals,
    },
    error::Error,
    helpers::humanize_keystroke,
    states::{
        ServerEvent, ServerView, ZedisGlobalStore, ZedisServerState, back_to_editor_tooltip, escalate_dangerous_body,
        i18n_common, i18n_search,
    },
    views::{focus_button, open_key_in_editor},
};
use gpui::{Action, Entity, SharedString, Subscription, Task, Window, div, prelude::*, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, StyledExt,
    button::{Button, ButtonGroup, ButtonVariants, DropdownButton},
    empty::{Empty, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    menu::PopupMenuItem,
    scroll::ScrollableElement,
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex,
};
use humansize::{DECIMAL, format_size};
use rust_i18n::t;
use schemars::JsonSchema;
use serde::Deserialize;
use tracing::info;
use zedis_core::search_params::{ParamKind, encode_param, is_vector_param, param_names};
use zedis_ui::{ZedisDialog, panel_header};

mod cursor;
mod index_forms;
mod query;
mod query_bar;
mod render;
mod results;

use query::{field_query_snippet, parse_u32, split_csv};

type Result<T, E = Error> = std::result::Result<T, E>;

/// Whether the run button issues an `FT.SEARCH` or an `FT.AGGREGATE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchMode {
    Search,
    Aggregate,
}

/// What kind of result was last produced — drives which result widget renders.
#[derive(Debug, Clone)]
enum LastResult {
    Search(SearchResult),
    Aggregate(AggregateResult),
}

/// The values of one TAG field, opened from its schema row.
struct TagValues {
    field: String,
    values: Vec<String>,
    loading: bool,
}

/// Content of the inline plan panel above the results — FT.EXPLAIN's
/// execution plan or FT.PROFILE's timing tree.
struct PlanOutput {
    /// `true` for FT.PROFILE (drives the panel title).
    profile: bool,
    text: SharedString,
}

const DEFAULT_LIMIT_COUNT: u32 = 10;
const SCHEMA_PANEL_HEIGHT: f32 = 160.0;

/// The four field types we expose in the create-index form. Vector and
/// GeoShape are intentionally excluded — they need more configuration
/// (dimensions, distance metric, GEOSHAPE coordinate system) than a
/// quick-create form should ask for. Users wanting those can issue
/// `FT.CREATE` from the terminal.
const CREATE_FIELD_TYPES: &[&str] = &["TEXT", "NUMERIC", "TAG", "GEO"];

/// One row in the create-index dialog's schema list. `id` is stable
/// across re-renders (rows can be removed mid-list, so we can't key off
/// vector position).
struct CreateFieldRow {
    id: u64,
    name: Entity<InputState>,
    field_type: SharedString,
    sortable: bool,
    no_stem: bool,
    no_index: bool,
}

/// Mutable state for the in-flight create-index dialog. `None` while
/// the form panel is closed.
struct CreateIndexForm {
    name: Entity<InputState>,
    on_json: bool,
    prefixes: Entity<InputState>,
    fields: Vec<CreateFieldRow>,
    next_field_id: u64,
}

/// Which boolean flag on a field-row to flip. Localised to this view —
/// see `toggle_create_field_flag`.
#[derive(Clone, Copy)]
enum CreateFieldFlag {
    Sortable,
    NoStem,
    NoIndex,
}

/// Single-field form for `FT.ALTER … SCHEMA ADD`. Lives alongside the
/// full create form but is intentionally simpler — adding an attribute
/// is a much smaller operation than reconfiguring the whole index.
struct AddFieldForm {
    name: Entity<InputState>,
    field_type: SharedString,
    sortable: bool,
    no_stem: bool,
    no_index: bool,
}

/// One `PARAMS` binding: the `$name` a query references, how its text is
/// encoded, and the input that holds the text.
struct ParamRow {
    name: String,
    kind: ParamKind,
    value: Entity<InputState>,
}

pub struct ZedisSearchManager {
    server_state: Entity<ZedisServerState>,
    indexes: Vec<SharedString>,
    selected_index: Option<SharedString>,
    /// Schema + stats for the currently selected index. `None` while loading
    /// or when no index is selected.
    index_info: Option<IndexInfo>,
    /// FT.TAGVALS of one field, shown under the schema rows.
    tag_values: Option<TagValues>,
    /// FT.SPELLCHECK's answer for the last query that matched nothing.
    spelling: Vec<SpellingSuggestion>,
    /// `true` if `FT._LIST` came back with the "unknown command" sentinel —
    /// the server doesn't have the RediSearch module loaded.
    module_unsupported: bool,
    mode: SearchMode,

    // Input entities (each owns its own state so they stay focusable
    // independently).
    query_input: Entity<InputState>,
    limit_offset_input: Entity<InputState>,
    limit_count_input: Entity<InputState>,
    return_input: Entity<InputState>,
    highlight_open_input: Entity<InputState>,
    highlight_close_input: Entity<InputState>,
    highlight_fields_input: Entity<InputState>,
    groupby_input: Entity<InputState>,
    reducer_args_input: Entity<InputState>,
    reducer_alias_input: Entity<InputState>,
    /// SORTBY field name (empty = no sort clause).
    sort_by_input: Entity<InputState>,
    /// DIALECT version string (empty = omit / server default).
    dialect_input: Entity<InputState>,
    /// `PARAMS` rows, one per `$name` ever seen in the query bar. Rows
    /// outlive their placeholder so retyping `$BLOB` never loses a pasted
    /// vector; only the names the query currently references are shown
    /// and sent (`active_params`).
    params: Vec<ParamRow>,

    reducer_fn: ReducerFn,
    /// Whether `FT.AGGREGATE` uses `WITHCURSOR` server-side pagination.
    use_cursor: bool,
    /// Active `(index, cursor_id)` from `FT.AGGREGATE … WITHCURSOR`.
    active_cursor: Option<(SharedString, u64)>,
    /// When SORTBY is set: `true` = DESC, `false` = ASC.
    sort_desc: bool,
    /// Collapse the schema inspector to free space for results.
    schema_collapsed: bool,
    last_result: Option<LastResult>,
    /// Inline FT.EXPLAIN / FT.PROFILE output; `None` hides the panel.
    plan: Option<PlanOutput>,
    error: Option<SharedString>,
    loading_indexes: bool,
    loading_info: bool,
    running_query: bool,
    /// Live form state for the create-index dialog. Lives on the view
    /// (not in an Rc inside the closure) so dialog buttons can mutate
    /// it through `cx.entity().update(...)` and trigger redraws via
    /// the same notify path the rest of the panel uses.
    create_form: Option<CreateIndexForm>,
    creating_index: bool,
    /// Live form state for the FT.ALTER add-field flow. At most one of
    /// `create_form` / `add_field_form` is `Some` at a time.
    add_field_form: Option<AddFieldForm>,
    altering_index: bool,
    dropping_index: bool,
    _fetch_task: Option<Task<()>>,
    _info_task: Option<Task<()>>,
    _query_task: Option<Task<()>>,
    _plan_task: Option<Task<()>>,
    _create_task: Option<Task<()>>,
    _alter_task: Option<Task<()>>,
    _drop_task: Option<Task<()>>,
    _tagvals_task: Option<Task<()>>,
    _spell_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ZedisSearchManager {
    pub fn new(server_state: Entity<ZedisServerState>, window: &mut Window, cx: &mut gpui::Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&server_state, |this, _state, event, cx| match event {
            ServerEvent::ServerSelected(_) => {
                this.close_active_cursor(cx);
                this.indexes.clear();
                this.selected_index = None;
                this.index_info = None;
                this.last_result = None;
                this.error = None;
                this.module_unsupported = false;
                this.refresh_indexes(cx);
            }
            // Also sent when writes are unlocked, the lock runs out or
            // read-only is toggled. Clearing on it threw the user's work away
            // and re-selected the *first* index, so a Drop or Add-field meant
            // for the index on screen went to another one. It only loads what
            // was never loaded — a panel restored before the connection
            // finished — and otherwise just redraws the write buttons.
            ServerEvent::ServerInfoUpdated => {
                if this.indexes.is_empty() && this.selected_index.is_none() {
                    this.refresh_indexes(cx);
                } else {
                    cx.notify();
                }
            }
            _ => {}
        }));

        let query_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "query_placeholder")));
        // Pressing Enter in the query bar triggers a run — keeps the UX
        // similar to `redis-cli` and the existing JSONPath bar.
        subscriptions.push(
            cx.subscribe_in(&query_input, window, |this, _state, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.run(window, cx),
                InputEvent::Change => this.sync_params(window, cx),
                _ => {}
            }),
        );
        let limit_offset_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let limit_count_input = cx.new(|cx| InputState::new(window, cx).default_value(DEFAULT_LIMIT_COUNT.to_string()));
        let return_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "return_placeholder")));
        let highlight_open_input = cx.new(|cx| InputState::new(window, cx).default_value("<mark>"));
        let highlight_close_input = cx.new(|cx| InputState::new(window, cx).default_value("</mark>"));
        let highlight_fields_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "highlight_fields_placeholder")));
        let groupby_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "groupby_placeholder")));
        let reducer_args_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "reducer_args_placeholder")));
        let reducer_alias_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "reducer_alias_placeholder")));
        let sort_by_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "sortby_placeholder")));
        let dialect_input = cx.new(|cx| InputState::new(window, cx).default_value("2"));

        let mut this = Self {
            server_state,
            indexes: Vec::new(),
            selected_index: None,
            index_info: None,
            tag_values: None,
            spelling: Vec::new(),
            module_unsupported: false,
            mode: SearchMode::Search,
            query_input,
            limit_offset_input,
            limit_count_input,
            return_input,
            highlight_open_input,
            highlight_close_input,
            highlight_fields_input,
            groupby_input,
            reducer_args_input,
            reducer_alias_input,
            sort_by_input,
            dialect_input,
            params: Vec::new(),
            reducer_fn: ReducerFn::Count,
            use_cursor: false,
            active_cursor: None,
            sort_desc: false,
            schema_collapsed: false,
            last_result: None,
            plan: None,
            error: None,
            loading_indexes: false,
            loading_info: false,
            running_query: false,
            create_form: None,
            creating_index: false,
            add_field_form: None,
            altering_index: false,
            dropping_index: false,
            _fetch_task: None,
            _info_task: None,
            _query_task: None,
            _plan_task: None,
            _create_task: None,
            _alter_task: None,
            _drop_task: None,
            _tagvals_task: None,
            _spell_task: None,
            _subscriptions: subscriptions,
        };
        this.refresh_indexes(cx);
        this
    }

    /// Re-fetch the list of indexes via `FT._LIST`. Triggered on view
    /// creation, when the server changes, and from the refresh button.
    fn refresh_indexes(&mut self, cx: &mut gpui::Context<Self>) {
        if self.loading_indexes {
            return;
        }
        let server_id = self.server_state.read(cx).server_id().to_string();
        if server_id.is_empty() {
            return;
        }
        let db = self.server_state.read(cx).db();
        self.loading_indexes = true;
        self._fetch_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                ft_list(&at).await
            });
            let result = task.await;
            let _ = handle.update(cx, |this, cx| {
                this.loading_indexes = false;
                match result {
                    Ok(listing) => {
                        this.module_unsupported = listing.unsupported;
                        this.indexes = listing.names.into_iter().map(Into::into).collect();
                        // Auto-select the first index if nothing's selected
                        // yet — saves the user a click for the common
                        // "open the panel, see what's in the first index"
                        // flow.
                        if this.selected_index.is_none()
                            && let Some(first) = this.indexes.first().cloned()
                        {
                            this.select_index(first, cx);
                        }
                        this.error = None;
                    }
                    Err(e) => {
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    fn select_index(&mut self, name: SharedString, cx: &mut gpui::Context<Self>) {
        self.close_active_cursor(cx);
        self.selected_index = Some(name.clone());
        self.index_info = None;
        self.last_result = None;
        self.plan = None;
        self.tag_values = None;
        self.spelling.clear();
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        self.loading_info = true;
        self._info_task = Some(cx.spawn(async move |handle, cx| {
            let server_id_for_task = server_id.clone();
            let name_for_task = name.clone();
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id_for_task, db);
                ft_info(&at, name_for_task.as_ref()).await
            });
            let result: Result<IndexInfo> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                this.loading_info = false;
                match result {
                    Ok(info) => {
                        this.index_info = Some(info);
                        this.error = None;
                    }
                    Err(e) => {
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Initialise the create-index form state and switch the panel into
    /// "create mode". The form is reset every time — there's no draft
    /// persistence since FT.CREATE is typically a one-shot configuration
    /// step. Rendered as an inline takeover of the panel body (not a
    /// modal dialog) so all event handlers can use the standard
    /// `cx.listener` reactivity path.
    /// Whether `FT.CREATE` / `FT.ALTER` / `FT.DROPINDEX` may run: a write
    /// the read-only and write-locked connections do not get.
    pub(super) fn can_write_index(&self, cx: &gpui::App) -> bool {
        self.server_state.read(cx).can(Capability::SearchIndexWrite)
    }
}

impl gpui::Render for ZedisSearchManager {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        // Each sub-render takes `&mut Context<Self>` and the returned
        // element has a lifetime tied to that borrow. Detach via
        // `into_any_element()` so we can compose them in one builder
        // chain without overlapping mutable borrows.
        let header = self.render_header(cx).into_any_element();

        // Create-index form takeover: when the form is open it
        // replaces the normal browser body. Cancel returns to the
        // browser.
        if self.create_form.is_some() {
            let form_panel = self.render_create_panel(cx).into_any_element();
            return v_flex()
                .size_full()
                .overflow_hidden()
                .child(header)
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .child(form_panel),
                )
                .into_any_element();
        }
        // Add-field form: same takeover pattern, smaller form.
        if self.add_field_form.is_some() {
            let form_panel = self.render_add_field_panel(cx).into_any_element();
            return v_flex()
                .size_full()
                .overflow_hidden()
                .child(header)
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .child(form_panel),
                )
                .into_any_element();
        }

        let body: gpui::AnyElement = if self.module_unsupported {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .child(Label::new(i18n_search(cx, "module_unsupported")).text_color(muted))
                .into_any_element()
        } else if self.loading_indexes && self.indexes.is_empty() {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .child(Label::new(i18n_common(cx, "loading")).text_color(muted))
                .into_any_element()
        } else if self.indexes.is_empty() {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .child(Label::new(i18n_search(cx, "no_indexes")).text_color(muted))
                .into_any_element()
        } else {
            let schema = self.render_schema_panel(window, cx).into_any_element();
            let query = self.render_query_bar(window, cx).into_any_element();
            let options = self.render_options_bar(cx).into_any_element();
            let plan = self.render_plan_panel(cx).map(|p| p.into_any_element());
            let results = self.render_results(cx).into_any_element();
            v_flex()
                .size_full()
                .child(schema)
                .child(query)
                .child(options)
                .children(plan)
                .child(
                    v_flex()
                        .flex_1()
                        .w_full()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .child(results),
                )
                .into_any_element()
        };

        v_flex()
            .size_full()
            .overflow_hidden()
            .child(header)
            .child(v_flex().flex_1().w_full().min_h_0().overflow_hidden().child(body))
            .into_any_element()
    }
}

#[cfg(test)]
mod knn_template_tests {
    use super::query::{KNN_DISTANCE_ALIAS, field_query_example, field_query_snippet};
    use zedis_connection::{FieldKind, FieldSchema};
    use zedis_core::search_params::{is_vector_param, param_names};

    fn vector_field() -> FieldSchema {
        let field = FieldSchema {
            name: "v".to_string(),
            kind_str: "VECTOR".to_string(),
            ..Default::default()
        };
        assert_eq!(field.kind(), FieldKind::Vector, "the templates dispatch on this");
        field
    }

    /// Both templates name the distance, and they name the *same* thing the
    /// Sort By prefill looks for — if they drift apart the query comes back
    /// in document-score order and nothing says why.
    #[test]
    fn the_vector_templates_ask_for_distance_order() {
        let field = vector_field();
        for query in [field_query_snippet(&field), field_query_example(&field)] {
            assert!(query.contains(&format!("AS {KNN_DISTANCE_ALIAS}")), "{query}");
        }
    }

    /// The alias trails `$BLOB`, and the param machinery reads backwards from
    /// it — so the blob must still be recognised as a vector slot and still
    /// be the one parameter. Get this wrong and the float encoding silently
    /// becomes a text one.
    #[test]
    fn the_alias_does_not_hide_the_vector_parameter() {
        let query = field_query_snippet(&vector_field());
        assert_eq!(param_names(&query), ["BLOB"]);
        assert!(is_vector_param(&query, "BLOB"), "{query}");
    }
}

#[cfg(test)]
mod spelling_tests {
    use super::query::replace_term;

    #[test]
    fn a_suggestion_replaces_the_term_as_a_whole_word_in_any_case() {
        assert_eq!(replace_term("@title:helo world", "helo", "hello"), "@title:hello world");
        assert_eq!(replace_term("Helo helo", "helo", "hello"), "hello hello");
        assert_eq!(
            replace_term("helloworld", "hello", "x"),
            "helloworld",
            "not inside a word"
        );
        assert_eq!(replace_term("@tags:{helo}", "helo", "hello"), "@tags:{hello}");
    }
}
