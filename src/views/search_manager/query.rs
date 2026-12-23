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

//! Query execution, parameter binding, spelling suggestions, tag values,
//! pagination, and snippet helpers for [`ZedisSearchManager`].

use super::*;

/// `suggestion` in place of every whole-word `term` in `query`, matched
/// without case; everything else stays as typed.
pub(super) fn replace_term(query: &str, term: &str, suggestion: &str) -> String {
    let needle = term.to_lowercase();
    let mut out = String::with_capacity(query.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.is_empty() {
            return;
        }
        if word.to_lowercase() == needle {
            out.push_str(suggestion);
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in query.chars() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

pub(super) fn parse_hybrid_args(raw: &str) -> std::result::Result<Vec<String>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("hybrid_query_required");
    }
    let Some(args) = shlex::split(trimmed) else {
        return Err("hybrid_invalid_syntax");
    };
    if args.is_empty() {
        return Err("hybrid_query_required");
    }
    Ok(args)
}

pub(super) fn is_hybrid_vsim_param(query: &str, name: &str) -> bool {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    let wanted = format!("${name}");
    tokens
        .windows(3)
        .any(|win| win[0].eq_ignore_ascii_case("VSIM") && win[1].starts_with('@') && win[2] == wanted)
}

fn hybrid_has_explicit_params(args: &[String]) -> bool {
    args.iter().any(|arg| arg.eq_ignore_ascii_case("PARAMS"))
}

impl ZedisSearchManager {
    /// Issue the query for the current mode. Reads input entities at
    /// call time and snapshots their values into the spawned task; no
    /// references escape the closure.
    pub(super) fn run(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) {
        if self.running_query {
            return;
        }
        self.close_active_cursor(cx);
        let Some(index) = self.selected_index.clone() else {
            self.error = Some(i18n_search(cx, "no_index_selected"));
            cx.notify();
            return;
        };
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }

        let mode = self.mode;
        if mode == SearchMode::Hybrid {
            let raw_query = self.hybrid_query_input.read(cx).value().to_string();
            let args = match parse_hybrid_args(&raw_query) {
                Ok(args) => args,
                Err(err_key) => {
                    self.error = Some(i18n_search(cx, err_key));
                    cx.notify();
                    return;
                }
            };
            let params = if hybrid_has_explicit_params(&args) {
                Vec::new()
            } else {
                match self.collect_params(&raw_query, cx) {
                    Ok(params) => params,
                    Err(message) => {
                        self.error = Some(message);
                        cx.notify();
                        return;
                    }
                }
            };
            self.running_query = true;
            self.error = None;
            self.spelling.clear();
            let index_for_task = index.clone();
            self._query_task = Some(cx.spawn(async move |handle, cx| {
                let task = cx.background_spawn(async move {
                    let at = ServerDb::new(&*server_id, db);
                    ft_hybrid_with_params(&at, index_for_task.as_ref(), &args, &params).await
                });
                let result: Result<SearchResult> = task.await.map_err(Into::into);
                let _ = handle.update(cx, |this, cx| {
                    this.running_query = false;
                    match result {
                        Ok(r) => {
                            this.last_result = Some(LastResult::Search(r));
                            this.last_result_mode = Some(SearchMode::Hybrid);
                            this.error = None;
                        }
                        Err(e) => {
                            this.error = Some(e.to_string().into());
                        }
                    }
                    cx.notify();
                });
            }));
            cx.notify();
            return;
        }

        let raw_query = self.query_input.read(cx).value().to_string();
        // RediSearch needs a non-empty query; the universal "match all"
        // value is `*`. Surface that as the default so an empty input
        // doesn't return an error.
        let query = if raw_query.trim().is_empty() {
            "*".to_string()
        } else {
            raw_query.trim().to_string()
        };

        let offset = parse_u32(&self.limit_offset_input.read(cx).value()).unwrap_or(0);
        let count = parse_u32(&self.limit_count_input.read(cx).value()).unwrap_or(DEFAULT_LIMIT_COUNT);
        let dialect = parse_u32(&self.dialect_input.read(cx).value());
        let params = match self.collect_params(&query, cx) {
            Ok(params) => params,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };

        self.running_query = true;
        self.error = None;
        self.spelling.clear();

        match mode {
            SearchMode::Search => {
                let return_fields = split_csv(&self.return_input.read(cx).value());
                let highlight_fields = split_csv(&self.highlight_fields_input.read(cx).value());
                let open = self.highlight_open_input.read(cx).value().to_string();
                let close = self.highlight_close_input.read(cx).value().to_string();
                let highlight_open = if highlight_fields.is_empty() || open.is_empty() {
                    None
                } else {
                    Some(open)
                };
                let highlight_close = if highlight_fields.is_empty() || close.is_empty() {
                    None
                } else {
                    Some(close)
                };
                let sort_raw = self.sort_by_input.read(cx).value().to_string();
                let sort_by = {
                    let t = sort_raw.trim();
                    if t.is_empty() { None } else { Some(t.to_string()) }
                };
                let opts = SearchOptions {
                    limit: (offset, count),
                    return_fields,
                    highlight_fields,
                    highlight_open,
                    highlight_close,
                    sort_by,
                    sort_desc: self.sort_desc,
                    dialect,
                    params,
                };
                let index_for_task = index.clone();
                let query_for_check = query.clone();
                self._query_task = Some(cx.spawn(async move |handle, cx| {
                    let task = cx.background_spawn(async move {
                        let at = ServerDb::new(&*server_id, db);
                        ft_search(&at, index_for_task.as_ref(), &query, &opts).await
                    });
                    let result: Result<SearchResult> = task.await.map_err(Into::into);
                    let _ = handle.update(cx, |this, cx| {
                        this.running_query = false;
                        match result {
                            Ok(r) => {
                                // Nothing matched a real query: ask the
                                // index what the user may have meant.
                                let nothing = r.total == 0 && query_for_check != "*";
                                this.last_result = Some(LastResult::Search(r));
                                this.last_result_mode = Some(SearchMode::Search);
                                this.error = None;
                                if nothing {
                                    this.spellcheck(index.clone(), query_for_check.clone(), dialect, cx);
                                }
                            }
                            Err(e) => {
                                this.error = Some(e.to_string().into());
                            }
                        }
                        cx.notify();
                    });
                }));
            }
            SearchMode::Aggregate => {
                let group_by = split_csv(&self.groupby_input.read(cx).value());
                let reducer_args = split_csv(&self.reducer_args_input.read(cx).value());
                let alias_str = self.reducer_alias_input.read(cx).value().to_string();
                let alias = if alias_str.trim().is_empty() {
                    None
                } else {
                    Some(alias_str.trim().to_string())
                };
                let reducer = Some(ReducerSpec {
                    func: Some(self.reducer_fn.clone()),
                    args: reducer_args,
                    alias,
                });
                let opts = AggregateOptions {
                    group_by,
                    reducer,
                    limit: Some((offset, count)),
                    dialect,
                    params,
                };
                if self.use_cursor {
                    self.run_aggregate_with_cursor(ServerDb::new(server_id, db), index, query, opts, count, cx);
                } else {
                    let index_for_task = index.clone();
                    self._query_task = Some(cx.spawn(async move |handle, cx| {
                        let task = cx.background_spawn(async move {
                            let at = ServerDb::new(&*server_id, db);
                            ft_aggregate(&at, index_for_task.as_ref(), &query, &opts).await
                        });
                        let result: Result<AggregateResult> = task.await.map_err(Into::into);
                        let _ = handle.update(cx, |this, cx| {
                            this.running_query = false;
                            match result {
                                Ok(r) => {
                                    this.last_result = Some(LastResult::Aggregate(r));
                                    this.last_result_mode = Some(SearchMode::Aggregate);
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
            }
            SearchMode::Hybrid => unreachable!("handled above"),
        }
        cx.notify();
    }

    /// FT.EXPLAIN (execution plan) or FT.PROFILE (run + timing tree) for
    /// the current query — the query builder's companion diagnostics.
    /// Output lands in the inline plan panel above the results.
    pub(super) fn run_plan(&mut self, profile: bool, cx: &mut gpui::Context<Self>) {
        if self.running_query {
            return;
        }
        let Some(index) = self.selected_index.clone() else {
            self.error = Some(i18n_search(cx, "no_index_selected"));
            cx.notify();
            return;
        };
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }

        if self.mode == SearchMode::Hybrid {
            if !profile {
                return;
            }
            if !self.supports_profile_hybrid(cx) {
                self.error = Some(i18n_search(cx, "profile_hybrid_requires_88"));
                cx.notify();
                return;
            }
            let raw_query = self.hybrid_query_input.read(cx).value().to_string();
            let args = match parse_hybrid_args(&raw_query) {
                Ok(args) => args,
                Err(err_key) => {
                    self.error = Some(i18n_search(cx, err_key));
                    cx.notify();
                    return;
                }
            };
            let params = if hybrid_has_explicit_params(&args) {
                Vec::new()
            } else {
                match self.collect_params(&raw_query, cx) {
                    Ok(params) => params,
                    Err(message) => {
                        self.error = Some(message);
                        cx.notify();
                        return;
                    }
                }
            };
            let limited = self.hybrid_profile_limited;
            self.running_query = true;
            self.error = None;
            self._plan_task = Some(cx.spawn(async move |handle, cx| {
                let task = cx.background_spawn(async move {
                    let at = ServerDb::new(&*server_id, db);
                    ft_profile_hybrid(&at, index.as_ref(), limited, &args, &params).await
                });
                let result: Result<(SearchResult, String)> = task.await.map_err(Into::into);
                let _ = handle.update(cx, |this, cx| {
                    this.running_query = false;
                    match result {
                        Ok((search_res, tree)) => {
                            this.last_result = Some(LastResult::Search(search_res));
                            this.last_result_mode = Some(SearchMode::Hybrid);
                            this.plan = Some(PlanOutput {
                                profile: true,
                                text: tree.into(),
                            });
                            this.error = None;
                        }
                        Err(e) => {
                            this.error = Some(e.to_string().into());
                        }
                    }
                    cx.notify();
                });
            }));
            cx.notify();
            return;
        }

        let raw_query = self.query_input.read(cx).value().to_string();
        let query = if raw_query.trim().is_empty() {
            "*".to_string()
        } else {
            raw_query.trim().to_string()
        };
        let dialect = parse_u32(&self.dialect_input.read(cx).value());
        let aggregate = self.mode == SearchMode::Aggregate;
        let params = match self.collect_params(&query, cx) {
            Ok(params) => params,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };

        self.running_query = true;
        self.error = None;
        self._plan_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                if profile {
                    ft_profile(&at, index.as_ref(), aggregate, &query, &params, dialect).await
                } else {
                    ft_explain(&at, index.as_ref(), &query, &params, dialect).await
                }
            });
            let result: Result<String> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                this.running_query = false;
                match result {
                    Ok(text) => {
                        this.plan = Some(PlanOutput {
                            profile,
                            text: text.into(),
                        });
                        this.error = None;
                    }
                    Err(e) => {
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn close_plan(&mut self, cx: &mut gpui::Context<Self>) {
        self.plan = None;
        cx.notify();
    }

    /// FT.SPELLCHECK for a query that matched nothing: the closest indexed
    /// terms for each term the index does not know. Best effort — a
    /// failure (an older module, a dialect it refuses) leaves the empty
    /// state as it is.
    fn spellcheck(&mut self, index: SharedString, query: String, dialect: Option<u32>, cx: &mut gpui::Context<Self>) {
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        self._spell_task = Some(cx.spawn(async move |handle, cx| {
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                ft_spellcheck(&at, index.as_ref(), &query, dialect).await
            });
            let result: Result<Vec<SpellingSuggestion>> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                match result {
                    Ok(suggestions) => this.spelling = suggestions,
                    Err(e) => info!(error = %e, "FT.SPELLCHECK skipped"),
                }
                cx.notify();
            });
        }));
    }

    /// Put `suggestion` where `term` is in the query and run again.
    pub(super) fn apply_spelling(
        &mut self,
        term: &str,
        suggestion: &str,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let current = self.query_input.read(cx).value().to_string();
        let next = replace_term(&current, term, suggestion);
        self.query_input.update(cx, |state, cx| {
            state.set_value(SharedString::from(next), window, cx);
        });
        self.run(window, cx);
    }

    /// FT.TAGVALS for `field`, shown under the schema rows; the same
    /// field's button a second time closes it.
    pub(super) fn toggle_tag_values(&mut self, field: String, cx: &mut gpui::Context<Self>) {
        if self.tag_values.as_ref().is_some_and(|open| open.field == field) {
            self.tag_values = None;
            self._tagvals_task = None;
            cx.notify();
            return;
        }
        let Some(index) = self.selected_index.clone() else {
            return;
        };
        let server_id = self.server_state.read(cx).server_id().to_string();
        let db = self.server_state.read(cx).db();
        if server_id.is_empty() {
            return;
        }
        self.tag_values = Some(TagValues {
            field: field.clone(),
            values: Vec::new(),
            loading: true,
        });
        self._tagvals_task = Some(cx.spawn(async move |handle, cx| {
            let field_for_task = field.clone();
            let task = cx.background_spawn(async move {
                let at = ServerDb::new(&*server_id, db);
                ft_tagvals(&at, index.as_ref(), &field_for_task).await
            });
            let result: Result<Vec<String>> = task.await.map_err(Into::into);
            let _ = handle.update(cx, |this, cx| {
                // The user may have closed it or opened another field.
                if !this.tag_values.as_ref().is_some_and(|open| open.field == field) {
                    return;
                }
                match result {
                    Ok(mut values) => {
                        values.sort();
                        this.tag_values = Some(TagValues {
                            field: field.clone(),
                            values,
                            loading: false,
                        });
                    }
                    Err(e) => {
                        this.tag_values = None;
                        this.error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// `@field:{value}` appended to the query, the value escaped for the
    /// query syntax.
    pub(super) fn insert_tag_value(
        &mut self,
        field: &str,
        value: &str,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let snippet = format!("@{field}:{{{}}}", escape_tag_value(value));
        let input = self.active_query_input().clone();
        input.update(cx, |state, cx| {
            let cur = state.value().to_string();
            let next = if cur.trim().is_empty() {
                snippet
            } else {
                format!("{} {}", cur.trim_end(), snippet)
            };
            state.set_value(SharedString::from(next), window, cx);
            state.focus(window, cx);
        });
        self.sync_params(window, cx);
        cx.notify();
    }

    /// Point Sort By at a KNN query's distance, unless the user has aimed it
    /// somewhere already.
    ///
    /// A vector query is only in distance order if it asks. RediSearch sorts
    /// by the *document's* score otherwise — and the `*` these templates open
    /// with gives every document the same one, so "the 10 nearest" would come
    /// back in an order that has nothing to do with distance, which is the
    /// one thing a vector search is for. Filling the box rather than sorting
    /// quietly underneath: the query says `AS vector_distance`, the box says
    /// `vector_distance`, and both are there to be edited or cleared.
    ///
    /// Not on Valkey: valkey-search returns a KNN query nearest-first by
    /// itself and refuses `SORTBY` on the distance alias ("field `dist` does
    /// not exist"), so there the box stays empty and the order is right
    /// anyway.
    fn aim_sort_at_the_distance(&mut self, query: &str, window: &mut Window, cx: &mut gpui::Context<Self>) {
        if !query.contains(KNN_DISTANCE_ALIAS) || !self.sort_by_input.read(cx).value().trim().is_empty() {
            return;
        }
        if self.server_state.read(cx).nodes_description().is_valkey {
            return;
        }
        self.sort_by_input.update(cx, |state, cx| {
            state.set_value(SharedString::from(KNN_DISTANCE_ALIAS), window, cx);
        });
        // Ascending is nearest-first, which is what "nearest neighbours" means.
        self.sort_desc = false;
    }

    /// Insert a type-aware query fragment for `field` into the query bar
    /// (e.g. `@price:[  ]` for NUMERIC, `@brand:{}` for TAG).
    pub(super) fn insert_field_query(
        &mut self,
        field: &FieldSchema,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let snippet = if self.mode == SearchMode::Hybrid && field.kind() == FieldKind::Vector {
            format!("VSIM @{} $BLOB KNN 2 K 10", field.name)
        } else {
            field_query_snippet(field)
        };
        if self.mode != SearchMode::Hybrid {
            self.aim_sort_at_the_distance(&snippet, window, cx);
        }
        let input = self.active_query_input().clone();
        input.update(cx, |state, cx| {
            let cur = state.value().to_string();
            let next = if cur.trim().is_empty() {
                snippet
            } else {
                format!("{} {}", cur.trim_end(), snippet)
            };
            state.set_value(SharedString::from(next), window, cx);
            state.focus(window, cx);
        });
        self.sync_params(window, cx);
        cx.notify();
    }

    /// Replace the query bar with `query` and optionally run immediately.
    pub(super) fn apply_example_query(
        &mut self,
        query: &str,
        run: bool,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.mode != SearchMode::Hybrid {
            self.aim_sort_at_the_distance(query, window, cx);
        }
        let input = self.active_query_input().clone();
        input.update(cx, |state, cx| {
            state.set_value(SharedString::from(query.to_string()), window, cx);
        });
        self.sync_params(window, cx);
        if run {
            self.run(window, cx);
        } else {
            cx.notify();
        }
    }

    /// Move the LIMIT offset by `pages` pages (−1 / +1) and re-run.
    pub(super) fn page_by(&mut self, pages: i32, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let offset = parse_u32(&self.limit_offset_input.read(cx).value()).unwrap_or(0);
        let count = parse_u32(&self.limit_count_input.read(cx).value())
            .unwrap_or(DEFAULT_LIMIT_COUNT)
            .max(1);
        let step = count.saturating_mul(pages.unsigned_abs());
        let mut next = if pages < 0 {
            offset.saturating_sub(step)
        } else {
            offset.saturating_add(step)
        };
        if let Some(LastResult::Search(r)) = &self.last_result
            && r.total > 0
        {
            let max_off = ((r.total - 1) / u64::from(count)) * u64::from(count);
            next = next.min(max_off.min(u64::from(u32::MAX)) as u32);
        }
        self.limit_offset_input.update(cx, |state, cx| {
            state.set_value(SharedString::from(next.to_string()), window, cx);
        });
        self.run(window, cx);
    }

    pub(super) fn open_hit_key(&mut self, doc_id: SharedString, cx: &mut gpui::Context<Self>) {
        open_key_in_editor(&self.server_state, doc_id, cx);
    }

    pub(super) fn toggle_schema_collapsed(&mut self, cx: &mut gpui::Context<Self>) {
        self.schema_collapsed = !self.schema_collapsed;
        cx.notify();
    }

    pub(super) fn toggle_sort_desc(&mut self, cx: &mut gpui::Context<Self>) {
        self.sort_desc = !self.sort_desc;
        cx.notify();
    }

    /// Example (label, query) pairs derived from the current schema, plus `*`.
    /// Keep one value row per `$name` the query references. New names get
    /// a row (vector slots — `KNN k @f $name`, `VECTOR_RANGE r $name` —
    /// default to FLOAT32, anything else to TEXT); names that vanished keep
    /// their row while it holds text, and are pruned once empty so typing
    /// `$BLOB` letter by letter leaves no `$B` / `$BL` litter behind.
    pub(super) fn sync_params(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let query = self.active_query_input().read(cx).value().to_string();
        let names = param_names(&query);
        let before = self.params.len();
        self.params
            .retain(|row| names.contains(&row.name) || !row.value.read(cx).value().trim().is_empty());
        for name in names {
            if self.params.iter().any(|row| row.name == name) {
                continue;
            }
            let kind = if is_vector_param(&query, &name) || is_hybrid_vsim_param(&query, &name) {
                ParamKind::Float32
            } else {
                ParamKind::Text
            };
            let value =
                cx.new(|cx| InputState::new(window, cx).placeholder(i18n_search(cx, "params_value_placeholder")));
            self.params.push(ParamRow { name, kind, value });
        }
        if self.params.len() != before {
            cx.notify();
        }
    }

    /// The rows the query currently references, in placeholder order.
    pub(super) fn active_params(&self, query: &str) -> Vec<&ParamRow> {
        param_names(query)
            .into_iter()
            .filter_map(|name| self.params.iter().find(|row| row.name == name))
            .collect()
    }

    /// Encode every active `$name` for the wire; the first missing or
    /// malformed value aborts with a message naming the parameter, so the
    /// server never sees a half-bound query.
    fn collect_params(&self, query: &str, cx: &gpui::App) -> Result<Vec<(String, Vec<u8>)>, SharedString> {
        let locale = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
        let mut out = Vec::new();
        for row in self.active_params(query) {
            let text = row.value.read(cx).value().to_string();
            if text.trim().is_empty() {
                return Err(t!("search.params_missing", name = row.name.as_str(), locale = locale)
                    .to_string()
                    .into());
            }
            let bytes = encode_param(row.kind, &text).map_err(|reason| {
                SharedString::from(
                    t!(
                        "search.params_invalid",
                        name = row.name.as_str(),
                        reason = reason,
                        locale = locale
                    )
                    .to_string(),
                )
            })?;
            out.push((row.name.clone(), bytes));
        }
        Ok(out)
    }

    pub(super) fn set_param_kind(&mut self, name: &str, kind: ParamKind, cx: &mut gpui::Context<Self>) {
        if let Some(row) = self.params.iter_mut().find(|row| row.name == name) {
            row.kind = kind;
            cx.notify();
        }
    }

    pub(super) fn example_queries(&self) -> Vec<(SharedString, String)> {
        if self.mode == SearchMode::Hybrid {
            let vector_field = self
                .index_info
                .as_ref()
                .and_then(|info| info.fields.iter().find(|f| f.kind() == FieldKind::Vector))
                .map(|f| f.name.as_str())
                .unwrap_or("vec");
            return vec![
                (
                    "RRF".into(),
                    format!("SEARCH * VSIM @{vector_field} $BLOB KNN 2 K 10 COMBINE RRF 0 LIMIT 0 20"),
                ),
                (
                    "LINEAR".into(),
                    format!(
                        "SEARCH * VSIM @{vector_field} $BLOB KNN 2 K 10 COMBINE LINEAR 4 ALPHA 0.5 BETA 0.5 LIMIT 0 20"
                    ),
                ),
            ];
        }
        let mut out = vec![("*".into(), "*".to_string())];
        let Some(info) = &self.index_info else {
            return out;
        };
        for field in info.fields.iter().take(4) {
            let q = field_query_example(field);
            let label: SharedString = format!("@{}", field.name).into();
            out.push((label, q));
        }
        out
    }
}

/// What the KNN templates below name the distance, and what
/// [`ZedisSearchManager::aim_sort_at_the_distance`] puts in Sort By. Any
/// name would do — RediSearch also exposes `__<field>_score` — but one the
/// query spells out is one the user can see, change and search for.
pub(super) const KNN_DISTANCE_ALIAS: &str = "vector_distance";

/// Type-aware fragment for chip-click insert (cursor-friendly placeholders).
pub(super) fn field_query_snippet(field: &FieldSchema) -> String {
    match field.kind() {
        FieldKind::Numeric => format!("@{}:[0 100]", field.name),
        FieldKind::Tag => format!("@{}:{{tag}}", field.name),
        FieldKind::Text => format!("@{}:term", field.name),
        FieldKind::Geo => format!("@{}:[0 0 1 km]", field.name),
        FieldKind::Vector => format!("*=>[KNN 10 @{} $BLOB AS {KNN_DISTANCE_ALIAS}]", field.name),
        FieldKind::GeoShape | FieldKind::Unknown(_) => format!("@{}", field.name),
    }
}

/// Slightly cleaner example string for empty-state buttons.
pub(super) fn field_query_example(field: &FieldSchema) -> String {
    match field.kind() {
        FieldKind::Numeric => format!("@{}:[0 1000]", field.name),
        FieldKind::Tag => format!("@{}:{{*}}", field.name),
        FieldKind::Text => format!("@{}:*", field.name),
        FieldKind::Geo => format!("@{}:[0 0 10 km]", field.name),
        FieldKind::Vector => format!("*=>[KNN 10 @{} $BLOB AS {KNN_DISTANCE_ALIAS}]", field.name),
        FieldKind::GeoShape | FieldKind::Unknown(_) => format!("@{}", field.name),
    }
}

/// Split a "comma or whitespace separated" user string into trimmed,
/// non-empty tokens. Used for RETURN / HIGHLIGHT / GROUPBY inputs.
pub(super) fn split_csv(s: &str) -> Vec<String> {
    s.split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

pub(super) fn parse_u32(s: &str) -> Option<u32> {
    s.trim().parse().ok()
}
