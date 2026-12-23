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

//! RediSearch (`FT.*`) command wrappers and response parsers.
//!
//! The module abstracts four flows surfaced by the search-manager view:
//! * `FT._LIST` — enumerate index names
//! * `FT.INFO`  — fetch schema + stats for one index
//! * `FT.SEARCH` — full-text query with optional HIGHLIGHT / RETURN / LIMIT
//! * `FT.AGGREGATE` — single-layer `GROUPBY` + `REDUCE` pipeline
//!
//! RediSearch responses vary across module versions and RESP2/RESP3
//! transports — the parsers below intentionally accept multiple shapes
//! and silently ignore unknown keys rather than fail the whole call,
//! since module upgrades shouldn't break the GUI.

#[cfg(target_family = "wasm")]
use crate::bridge::BridgeQuery as _;
use crate::error::Error;
use crate::reply;
use crate::server_db::ServerDb;
use redis::{Cmd, Value, cmd};

mod cursor;
mod hybrid;
pub use cursor::{AggregateCursorResult, ft_aggregate_cursor, ft_cursor_del, ft_cursor_read};
pub use hybrid::{ft_hybrid, ft_hybrid_with_params, ft_profile_hybrid};

type Result<T, E = Error> = std::result::Result<T, E>;

/// Field categories RediSearch can index. The set tracks the official
/// schema vocabulary; unrecognised types from future versions land in
/// [`FieldKind::Unknown`] so the schema panel still renders.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    Text,
    Numeric,
    Tag,
    Geo,
    Vector,
    GeoShape,
    Unknown(String),
}

impl FieldKind {
    fn from_str(s: &str) -> Self {
        match s.to_ascii_uppercase().as_str() {
            "TEXT" => FieldKind::Text,
            "NUMERIC" => FieldKind::Numeric,
            "TAG" => FieldKind::Tag,
            "GEO" => FieldKind::Geo,
            "VECTOR" => FieldKind::Vector,
            "GEOSHAPE" => FieldKind::GeoShape,
            other => FieldKind::Unknown(other.to_string()),
        }
    }
}

/// One attribute / field as declared in the index's schema.
#[derive(Debug, Clone, Default)]
pub struct FieldSchema {
    pub name: String,
    pub kind_str: String,
    pub sortable: bool,
    pub no_index: bool,
    pub no_stem: bool,
    pub weight: Option<f64>,
    pub separator: Option<String>,
}

impl FieldSchema {
    pub fn kind(&self) -> FieldKind {
        FieldKind::from_str(&self.kind_str)
    }
}

/// Decoded view of `FT.INFO`. Only the fields the UI actually renders
/// are kept; everything else is dropped during parse.
#[derive(Debug, Clone, Default)]
pub struct IndexInfo {
    pub num_docs: u64,
    pub max_doc_id: u64,
    pub num_terms: u64,
    pub num_records: u64,
    /// `true` while the module is still backfilling the index from
    /// pre-existing keys (immediately after `FT.CREATE`): RediSearch's
    /// `indexing`, valkey-search's `backfill_in_progress`. Surfaced in
    /// the schema header so users don't mistake "still indexing" for
    /// "0 documents found".
    pub indexing: bool,
    /// Number of keys that matched the index's prefix but failed to be
    /// indexed — typically because they were stored as `HASH` while the
    /// index was created `ON JSON` (or vice versa). A non-zero value is
    /// the most actionable diagnostic for "I have data but the index
    /// shows 0 docs".
    pub indexing_failures: u64,
    pub fields: Vec<FieldSchema>,
    /// HASH / JSON — the underlying storage the index reads from.
    pub key_type: String,
    /// Key prefixes the index watches (empty means all keys).
    pub prefixes: Vec<String>,
    pub language: Option<String>,
    /// Memory the index parts take, from FT.INFO's `*_mb` fields (MiB,
    /// converted to bytes). `None` where the module does not report one.
    pub inverted_index_bytes: Option<u64>,
    pub vector_index_bytes: Option<u64>,
    pub doc_table_bytes: Option<u64>,
    pub sortable_values_bytes: Option<u64>,
    pub key_table_bytes: Option<u64>,
    pub offset_vectors_bytes: Option<u64>,
    /// Share of the matching keys indexed so far, `0.0..=1.0` —
    /// RediSearch's `percent_indexed`, valkey-search's
    /// `backfill_complete_percent` (a fraction too, despite the name).
    pub percent_indexed: Option<f64>,
    pub bytes_per_record_avg: Option<f64>,
}

impl IndexInfo {
    /// Everything FT.INFO reports a size for, added up; `None` when it
    /// reports none.
    pub fn index_bytes(&self) -> Option<u64> {
        let parts = [
            self.inverted_index_bytes,
            self.vector_index_bytes,
            self.doc_table_bytes,
            self.sortable_values_bytes,
            self.key_table_bytes,
            self.offset_vectors_bytes,
        ];
        if parts.iter().all(Option::is_none) {
            return None;
        }
        Some(parts.into_iter().flatten().sum())
    }
}

/// One misspelled query term and what `FT.SPELLCHECK` proposes for it,
/// best score first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpellingSuggestion {
    pub term: String,
    /// `(suggestion, score)`.
    pub suggestions: Vec<(String, f64)>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    /// `(offset, count)`. `(0, 10)` is the RediSearch default.
    pub limit: (u32, u32),
    /// Empty ⇒ return all stored fields.
    pub return_fields: Vec<String>,
    /// Empty ⇒ no `HIGHLIGHT` clause at all.
    pub highlight_fields: Vec<String>,
    /// Default tags used if `HIGHLIGHT` is enabled and the user picked the
    /// "wrap with these markers" preset.
    pub highlight_open: Option<String>,
    pub highlight_close: Option<String>,
    /// `SORTBY <field> [ASC|DESC]`. Field must be SORTABLE in the schema.
    pub sort_by: Option<String>,
    /// When `sort_by` is set, `false` = ASC (default), `true` = DESC.
    pub sort_desc: bool,
    /// Query dialect version (`DIALECT N`). `None` omits the clause so the
    /// server default applies. Dialects ≥ 2 unlock modern syntax.
    pub dialect: Option<u32>,
    /// `PARAMS` bindings for the query's `$name` placeholders — values are
    /// raw bytes because a KNN / VECTOR_RANGE blob is a binary float array.
    pub params: Vec<(String, Vec<u8>)>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchHit {
    pub doc_id: String,
    pub fields: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchResult {
    /// Total matching documents (not the page size).
    pub total: u64,
    pub hits: Vec<SearchHit>,
}

/// Single-stage aggregation: one `GROUPBY` + one reducer. The view
/// builder constrains the user to this shape; more complex pipelines
/// would need an additional `stages` field here.
#[derive(Debug, Clone, Default)]
pub struct AggregateOptions {
    pub group_by: Vec<String>,
    pub reducer: Option<ReducerSpec>,
    pub limit: Option<(u32, u32)>,
    /// `DIALECT N` — a KNN clause needs ≥ 2 here just like in FT.SEARCH.
    pub dialect: Option<u32>,
    /// `PARAMS` bindings, see [`SearchOptions::params`].
    pub params: Vec<(String, Vec<u8>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReducerFn {
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
    StdDev,
    Quantile,
    ToList,
    FirstValue,
}

impl ReducerFn {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReducerFn::Count => "COUNT",
            ReducerFn::CountDistinct => "COUNT_DISTINCT",
            ReducerFn::Sum => "SUM",
            ReducerFn::Avg => "AVG",
            ReducerFn::Min => "MIN",
            ReducerFn::Max => "MAX",
            ReducerFn::StdDev => "STDDEV",
            ReducerFn::Quantile => "QUANTILE",
            ReducerFn::ToList => "TOLIST",
            ReducerFn::FirstValue => "FIRST_VALUE",
        }
    }
    /// How many positional arguments the reducer expects (excluding the
    /// field name itself for COUNT, which takes 0 args).
    pub fn arity(&self) -> usize {
        match self {
            // COUNT takes no field argument
            ReducerFn::Count => 0,
            // QUANTILE needs the field + a percentile (e.g. `0.5`)
            ReducerFn::Quantile => 2,
            // Everything else takes a single field name
            _ => 1,
        }
    }
    pub fn all() -> [ReducerFn; 10] {
        [
            ReducerFn::Count,
            ReducerFn::CountDistinct,
            ReducerFn::Sum,
            ReducerFn::Avg,
            ReducerFn::Min,
            ReducerFn::Max,
            ReducerFn::StdDev,
            ReducerFn::Quantile,
            ReducerFn::ToList,
            ReducerFn::FirstValue,
        ]
    }
}

/// Inputs for `FT.CREATE`. Mirrors a subset of the official option
/// surface — index identity, key-type binding, prefix filter, and the
/// schema's per-field declarations. WEIGHT / SEPARATOR / VECTOR-specific
/// knobs are intentionally omitted from this MVP form; users who need
/// them can still drop into a CLI/Terminal.
#[derive(Debug, Clone, Default)]
pub struct CreateIndexOptions {
    pub index: String,
    /// `false` ⇒ `ON HASH` (the default), `true` ⇒ `ON JSON` (RediSearch
    /// 2.6+ with the JSON module loaded).
    pub on_json: bool,
    pub prefixes: Vec<String>,
    pub fields: Vec<CreateFieldSpec>,
}

#[derive(Debug, Clone, Default)]
pub struct CreateFieldSpec {
    pub name: String,
    /// One of `TEXT` / `NUMERIC` / `TAG` / `GEO`. Free-form so we can
    /// add future types without code churn — the form constrains the
    /// user to the supported subset.
    pub field_type: String,
    pub sortable: bool,
    pub no_stem: bool,
    pub no_index: bool,
}

/// Drop an existing index. `delete_documents` controls the destructive
/// `DD` suffix — `true` removes the indexed documents from Redis along
/// with the index definition, `false` (the safer default) only removes
/// the index leaving raw key data intact.
///
/// valkey-search has no `DD`: it answers "wrong number of arguments" and
/// drops nothing, which is said in those words rather than the server's,
/// so the person can untick the option and drop the index alone.
pub async fn ft_dropindex(at: &ServerDb, index: &str, delete_documents: bool) -> Result<()> {
    let conn = &mut at.connection().await?;
    let mut c = cmd("FT.DROPINDEX");
    c.arg(index);
    if delete_documents {
        c.arg("DD");
    }
    match c.query_async::<()>(conn).await {
        Ok(()) => Ok(()),
        Err(e) if delete_documents && e.to_string().contains("wrong number of arguments") => Err(Error::Invalid {
            message:
                "this server's FT.DROPINDEX cannot delete the documents with the index (valkey-search has no DD); \
                      nothing was dropped — drop the index without its documents"
                    .to_string(),
        }),
        Err(e) => Err(e.into()),
    }
}

/// Add a new attribute to an existing index via `FT.ALTER`. RediSearch
/// only supports *adding* fields — type changes and removals require a
/// drop + recreate cycle. Existing documents are re-scanned and
/// back-indexed against the new field, which is typically fast but
/// blocks proportional to dataset size; the indexer runs in the
/// background after the command returns.
pub async fn ft_alter_add(at: &ServerDb, index: &str, field: &CreateFieldSpec) -> Result<()> {
    let conn = &mut at.connection().await?;
    let mut c = cmd("FT.ALTER");
    c.arg(index).arg("SCHEMA").arg("ADD");
    push_field_options(&mut c, field);
    let _: () = c.query_async(conn).await?;
    Ok(())
}

/// A field's name, type and options, in the order RediSearch parses them:
/// `NOSTEM` belongs to the TEXT options that follow the type, and the
/// generic `SORTABLE` / `NOINDEX` come after. `… TEXT SORTABLE NOSTEM` read
/// `NOSTEM` as the next field's name, and the index was refused ("Field
/// `NOSTEM` does not have a type").
fn push_field_options(c: &mut redis::Cmd, field: &CreateFieldSpec) {
    c.arg(field.name.as_str()).arg(field.field_type.as_str());
    if field.no_stem {
        c.arg("NOSTEM");
    }
    if field.sortable {
        c.arg("SORTABLE");
    }
    if field.no_index {
        c.arg("NOINDEX");
    }
}

pub async fn ft_create(at: &ServerDb, opts: &CreateIndexOptions) -> Result<()> {
    let conn = &mut at.connection().await?;
    let mut c = cmd("FT.CREATE");
    c.arg(opts.index.as_str());
    c.arg("ON").arg(if opts.on_json { "JSON" } else { "HASH" });
    if !opts.prefixes.is_empty() {
        c.arg("PREFIX").arg(opts.prefixes.len());
        for p in &opts.prefixes {
            c.arg(p.as_str());
        }
    }
    c.arg("SCHEMA");
    for f in &opts.fields {
        // For JSON-backed indexes the identifier uses JSONPath form, but
        // the form lets users type either `$.title` or `title`; pass it
        // through verbatim. AS-aliases aren't surfaced here yet.
        // NOSTEM is only meaningful for TEXT; the form gates it.
        push_field_options(&mut c, f);
    }
    let _: () = c.query_async(conn).await?;
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct ReducerSpec {
    pub func: Option<ReducerFn>,
    pub args: Vec<String>,
    pub alias: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AggregateResult {
    /// First element of the reply. Not trustworthy across module
    /// versions: RediSearch <2.6 always reports 1, and some pipelines
    /// report the page size rather than the match total — treat it as a
    /// total only when it exceeds `rows.len()` (the view's header does
    /// exactly that; paging uses the full-page heuristic instead).
    pub total: u64,
    /// Each row is a list of `(field, value)` pairs.
    pub rows: Vec<Vec<(String, String)>>,
}

/// Returned-shape indicator for `FT._LIST`: an empty `Vec` is ambiguous
/// (server doesn't have RediSearch, vs. has it but no indexes yet).
#[derive(Debug, Clone, Default)]
pub struct IndexListing {
    pub names: Vec<String>,
    /// True ⇒ the server returned `ERR unknown command` for `FT._LIST`.
    /// UI uses this to show "RediSearch module not loaded" instead of "no
    /// indexes".
    pub unsupported: bool,
}

pub async fn ft_list(at: &ServerDb) -> Result<IndexListing> {
    let conn = &mut at.connection().await?;
    let res: redis::RedisResult<Vec<String>> = cmd("FT._LIST").query_async(conn).await;
    match res {
        Ok(names) => {
            // On a cluster every master answers with the index list (an
            // index lives on all of them) and the replies are joined: one
            // name per master. Each once, in the order first seen.
            let mut seen = std::collections::HashSet::new();
            Ok(IndexListing {
                names: names.into_iter().filter(|name| seen.insert(name.clone())).collect(),
                unsupported: false,
            })
        }
        Err(e) if reply::is_unsupported(&e) => Ok(IndexListing {
            unsupported: true,
            ..Default::default()
        }),
        Err(e) => Err(e.into()),
    }
}

pub async fn ft_info(at: &ServerDb, index: &str) -> Result<IndexInfo> {
    let conn = &mut at.connection().await?;
    let value: Value = cmd("FT.INFO").arg(index).query_async(conn).await?;
    parse_info(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.INFO {index} returned unexpected shape"),
    })
}

/// `FT.EXPLAIN index query [DIALECT n]` — the query's execution plan as
/// the server's own indented tree, one bulk string with embedded
/// newlines. Also valid for the query half of an aggregation (the plan
/// covers the filter expression, not the pipeline).
/// `PARAMS n name value …` — binary-safe values, so a vector blob goes out
/// as the exact bytes the field's TYPE expects.
pub(super) fn push_params(c: &mut Cmd, params: &[(String, Vec<u8>)]) {
    if params.is_empty() {
        return;
    }
    c.arg("PARAMS").arg(params.len() * 2);
    for (name, value) in params {
        c.arg(name.as_str()).arg(value.as_slice());
    }
}

fn push_dialect(c: &mut Cmd, dialect: Option<u32>) {
    if let Some(d) = dialect {
        c.arg("DIALECT").arg(d);
    }
}

/// `FT.EXPLAIN index query [PARAMS …] [DIALECT n]` — a parameterised query
/// cannot even be planned without its bindings ("No such parameter").
fn explain_cmd(index: &str, query: &str, params: &[(String, Vec<u8>)], dialect: Option<u32>) -> Cmd {
    let mut c = cmd("FT.EXPLAIN");
    c.arg(index).arg(query);
    push_params(&mut c, params);
    push_dialect(&mut c, dialect);
    c
}

pub async fn ft_explain(
    at: &ServerDb,
    index: &str,
    query: &str,
    params: &[(String, Vec<u8>)],
    dialect: Option<u32>,
) -> Result<String> {
    let conn = &mut at.connection().await?;
    let value: Value = explain_cmd(index, query, params, dialect).query_async(conn).await?;
    reply::text(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.EXPLAIN {index} returned unexpected shape"),
    })
}

/// `FT.PROFILE index SEARCH|AGGREGATE QUERY query [PARAMS …] [DIALECT n]`.
fn profile_cmd(index: &str, aggregate: bool, query: &str, params: &[(String, Vec<u8>)], dialect: Option<u32>) -> Cmd {
    let mut c = cmd("FT.PROFILE");
    c.arg(index)
        .arg(if aggregate { "AGGREGATE" } else { "SEARCH" })
        .arg("QUERY")
        .arg(query);
    push_params(&mut c, params);
    push_dialect(&mut c, dialect);
    c
}

/// `FT.PROFILE` — run the query and return the profile section
/// (parsing/iterator timings) rendered as indented text. The reply nests
/// differently per module version and RESP transport, so instead of
/// committing to a schema the raw tree is pretty-printed — robust the same
/// way the other parsers here are.
pub async fn ft_profile(
    at: &ServerDb,
    index: &str,
    aggregate: bool,
    query: &str,
    params: &[(String, Vec<u8>)],
    dialect: Option<u32>,
) -> Result<String> {
    let conn = &mut at.connection().await?;
    let value: Value = profile_cmd(index, aggregate, query, params, dialect)
        .query_async(conn)
        .await?;
    let profile = profile_section(&value);
    let mut out = String::new();
    pretty_value(profile, 0, &mut out);
    if out.trim().is_empty() {
        return Err(Error::Invalid {
            message: format!("FT.PROFILE {index} returned unexpected shape"),
        });
    }
    Ok(out)
}

/// Build an `FT.SEARCH` invocation. Options that are "empty" simply omit
/// their clause.
fn search_cmd(index: &str, query: &str, opts: &SearchOptions) -> Cmd {
    let mut c = cmd("FT.SEARCH");
    c.arg(index).arg(query);
    if !opts.return_fields.is_empty() {
        c.arg("RETURN").arg(opts.return_fields.len());
        for f in &opts.return_fields {
            c.arg(f.as_str());
        }
    }
    if !opts.highlight_fields.is_empty() {
        c.arg("HIGHLIGHT").arg("FIELDS").arg(opts.highlight_fields.len());
        for f in &opts.highlight_fields {
            c.arg(f.as_str());
        }
        if let (Some(open), Some(close)) = (&opts.highlight_open, &opts.highlight_close) {
            c.arg("TAGS").arg(open.as_str()).arg(close.as_str());
        }
    }
    if let Some(field) = &opts.sort_by
        && !field.is_empty()
    {
        c.arg("SORTBY").arg(field.as_str());
        if opts.sort_desc {
            c.arg("DESC");
        } else {
            c.arg("ASC");
        }
    }
    let (offset, count) = opts.limit;
    c.arg("LIMIT").arg(offset).arg(count);
    push_params(&mut c, &opts.params);
    push_dialect(&mut c, opts.dialect);
    c
}

pub async fn ft_search(at: &ServerDb, index: &str, query: &str, opts: &SearchOptions) -> Result<SearchResult> {
    let conn = &mut at.connection().await?;
    let value: Value = search_cmd(index, query, opts).query_async(conn).await?;
    parse_search(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.SEARCH {index} returned unexpected shape"),
    })
}

/// A reducer argument as it goes on the wire: a field name takes the `@`
/// sigil; one that has it already, or a numeric literal (QUANTILE's
/// percentile), is passed as written.
fn reducer_arg(arg: &str) -> String {
    if !arg.starts_with('@') && !is_numeric_literal(arg) {
        format!("@{arg}")
    } else {
        arg.to_string()
    }
}

/// Every field an aggregate reads — grouped by, or reduced over — spelled
/// `@field`, once each in order of first use.
fn aggregate_fields(opts: &AggregateOptions) -> Vec<String> {
    let mut fields: Vec<String> = Vec::new();
    let grouped = opts.group_by.iter().map(|f| format!("@{f}"));
    let reduced = opts
        .reducer
        .iter()
        .flat_map(|reducer| reducer.args.iter())
        .map(|arg| reducer_arg(arg))
        .filter(|arg| arg.starts_with('@'));
    for field in grouped.chain(reduced) {
        if !fields.contains(&field) {
            fields.push(field);
        }
    }
    fields
}

/// `FT.AGGREGATE`. With `load_fields` — valkey-search — the grouped and
/// reduced fields are `LOAD`ed ahead of the GROUPBY: that pipeline works on
/// what `LOAD` put in its working set and nothing else, a SORTABLE field
/// being no shortcut there as it is on RediSearch, so without it a GROUPBY
/// on `@kind` put every match in one bucket named by nothing and answered a
/// single `count`. RediSearch is sent no `LOAD`: there a SORTABLE field is
/// read from the index, and `LOAD` would read the hash instead.
fn aggregate_cmd(index: &str, query: &str, opts: &AggregateOptions, load_fields: bool) -> Cmd {
    aggregate_cmd_with_cursor(index, query, opts, load_fields, None)
}

pub(super) fn aggregate_cmd_with_cursor(
    index: &str,
    query: &str,
    opts: &AggregateOptions,
    load_fields: bool,
    cursor_count: Option<u32>,
) -> Cmd {
    let mut c = cmd("FT.AGGREGATE");
    c.arg(index).arg(query);
    if !opts.group_by.is_empty() {
        if load_fields {
            let fields = aggregate_fields(opts);
            c.arg("LOAD").arg(fields.len());
            for field in &fields {
                c.arg(field.as_str());
            }
        }
        c.arg("GROUPBY").arg(opts.group_by.len());
        for f in &opts.group_by {
            // GROUPBY fields use `@field` form on the wire.
            c.arg(format!("@{}", f.as_str()));
        }
        if let Some(reducer) = &opts.reducer
            && let Some(func) = &reducer.func
        {
            c.arg("REDUCE").arg(func.as_str()).arg(reducer.args.len());
            for arg in &reducer.args {
                c.arg(reducer_arg(arg));
            }
            if let Some(alias) = &reducer.alias {
                c.arg("AS").arg(alias.as_str());
            }
        }
    }
    if cursor_count.is_none()
        && let Some((offset, count)) = opts.limit
    {
        c.arg("LIMIT").arg(offset).arg(count);
    }
    if let Some(read_count) = cursor_count {
        c.arg("WITHCURSOR").arg("COUNT").arg(read_count.max(1));
    }
    push_params(&mut c, &opts.params);
    push_dialect(&mut c, opts.dialect);
    c
}

pub async fn ft_aggregate(at: &ServerDb, index: &str, query: &str, opts: &AggregateOptions) -> Result<AggregateResult> {
    // valkey-search reads only what `LOAD` put in the working set (see
    // `aggregate_cmd`).
    let load_fields = at.client().await?.is_valkey();
    let conn = &mut at.connection().await?;
    let value: Value = aggregate_cmd(index, query, opts, load_fields).query_async(conn).await?;
    parse_aggregate(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.AGGREGATE {index} returned unexpected shape"),
    })
}

// -------- parsers --------

fn is_numeric_literal(s: &str) -> bool {
    s.trim().parse::<f64>().is_ok()
}

/// FT.INFO's `*_mb` sizes are mebibytes (`bytes / 1024²`), as a decimal
/// string on RESP2 and a double on RESP3.
fn mib_to_bytes(v: &Value) -> Option<u64> {
    reply::float(v)
        .filter(|mib| mib.is_finite() && *mib >= 0.)
        .map(|mib| (mib * 1_048_576.).round() as u64)
}

/// `FT.TAGVALS index field` — every distinct value of a TAG field. Not
/// paginated by the server, so the caller decides how many to show.
pub async fn ft_tagvals(at: &ServerDb, index: &str, field: &str) -> Result<Vec<String>> {
    let conn = &mut at.connection().await?;
    let value: Value = cmd("FT.TAGVALS").arg(index).arg(field).query_async(conn).await?;
    Ok(match value {
        Value::Array(items) | Value::Set(items) => items.iter().filter_map(reply::text).collect(),
        _ => Vec::new(),
    })
}

/// A TAG value as it is written inside `@field:{…}`: the query syntax
/// reads punctuation and spaces as separators, so each one is escaped.
pub fn escape_tag_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 4);
    for c in value.chars() {
        if c.is_whitespace() || r#",.<>{}[]"':;!@#$%^&*()-+=~/\|"#.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `FT.SPELLCHECK index query [DIALECT n]` — for each term the index
/// does not know, the closest terms it does, best first.
pub async fn ft_spellcheck(
    at: &ServerDb,
    index: &str,
    query: &str,
    dialect: Option<u32>,
) -> Result<Vec<SpellingSuggestion>> {
    let conn = &mut at.connection().await?;
    let mut c = cmd("FT.SPELLCHECK");
    c.arg(index).arg(query);
    push_dialect(&mut c, dialect);
    let value: Value = c.query_async(conn).await?;
    Ok(parse_spellcheck(&value))
}

/// RESP2 answers `[["TERM", term, [[score, suggestion], …]], …]`; RESP3
/// `{"results": {term: [{suggestion: score}, …]}}`. Terms the server
/// has nothing for are dropped.
fn parse_spellcheck(v: &Value) -> Vec<SpellingSuggestion> {
    let mut out = Vec::new();
    match v {
        Value::Array(items) => {
            for item in items {
                let Value::Array(parts) = item else { continue };
                let [tag, term, suggestions] = parts.as_slice() else {
                    continue;
                };
                if !reply::text(tag).is_some_and(|tag| tag.eq_ignore_ascii_case("TERM")) {
                    continue;
                }
                let Some(term) = reply::text(term) else {
                    continue;
                };
                out.push(SpellingSuggestion {
                    term,
                    suggestions: parse_suggestions(suggestions),
                });
            }
        }
        Value::Map(entries) => {
            for (key, val) in entries {
                if !reply::text(key).is_some_and(|key| key.eq_ignore_ascii_case("results")) {
                    continue;
                }
                if let Value::Map(terms) = val {
                    for (term, suggestions) in terms {
                        let Some(term) = reply::text(term) else {
                            continue;
                        };
                        out.push(SpellingSuggestion {
                            term,
                            suggestions: parse_suggestions(suggestions),
                        });
                    }
                }
            }
        }
        _ => {}
    }
    out.retain(|entry| !entry.suggestions.is_empty());
    for entry in &mut out {
        entry
            .suggestions
            .sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    }
    out
}

fn parse_suggestions(v: &Value) -> Vec<(String, f64)> {
    let Value::Array(items) = v else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            // RESP2: `[score, suggestion]`.
            Value::Array(pair) => match pair.as_slice() {
                [score, suggestion] => Some((reply::text(suggestion)?, reply::float(score).unwrap_or(0.))),
                _ => None,
            },
            // RESP3: `{suggestion: score}`.
            Value::Map(entry) => entry
                .first()
                .and_then(|(suggestion, score)| Some((reply::text(suggestion)?, reply::float(score).unwrap_or(0.)))),
            _ => None,
        })
        .collect()
}

/// Bare flags an attribute array may carry that [`parse_field_definition`]
/// does not track — a slot each, never a key and its value.
const BARE_FLAGS: [&str; 6] = [
    "casesensitive",
    "withsuffixtrie",
    "unf",
    "indexempty",
    "indexmissing",
    "nocase",
];

/// The tokens [`parse_field_definition`] reads, key or flag.
const KNOWN_TOKENS: [&str; 8] = [
    "identifier",
    "attribute",
    "type",
    "weight",
    "separator",
    "sortable",
    "noindex",
    "nostem",
];

fn parse_field_definition(v: &Value) -> Option<FieldSchema> {
    // Attribute arrays mix `key value` pairs with bare flag tokens
    // (`SORTABLE`, `NOINDEX`, `NOSTEM`), so a plain pair iterator can't
    // describe them — walk linearly instead, peeking ahead for values.
    //
    // RESP3 may deliver this as a Map; in that case there are no bare
    // flags and pair extraction is sufficient.
    if let Value::Map(_) = v {
        return parse_field_definition_from_pairs(reply::pairs(v)?);
    }
    let items = match v {
        Value::Array(items) => items,
        _ => return None,
    };
    let mut field = FieldSchema::default();
    let mut legacy_name_candidate: Option<String> = None;
    let mut i = 0;
    while i < items.len() {
        let token = match reply::text(&items[i]) {
            Some(s) => s,
            None => {
                i += 1;
                continue;
            }
        };
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            // Bare flags (no value follows).
            "sortable" => {
                field.sortable = true;
                i += 1;
            }
            "noindex" => {
                field.no_index = true;
                i += 1;
            }
            "nostem" => {
                field.no_stem = true;
                i += 1;
            }
            // Keyed values.
            "identifier" => {
                if field.name.is_empty()
                    && let Some(next) = items.get(i + 1)
                    && let Some(s) = reply::text(next)
                {
                    field.name = s;
                }
                i += 2;
            }
            "attribute" => {
                if let Some(next) = items.get(i + 1)
                    && let Some(s) = reply::text(next)
                {
                    field.name = s;
                }
                i += 2;
            }
            "type" => {
                if let Some(next) = items.get(i + 1)
                    && let Some(s) = reply::text(next)
                {
                    field.kind_str = s;
                }
                i += 2;
            }
            "weight" => {
                if let Some(next) = items.get(i + 1) {
                    field.weight = reply::text(next).and_then(|s| s.parse().ok());
                }
                i += 2;
            }
            "separator" => {
                if let Some(next) = items.get(i + 1) {
                    field.separator = reply::text(next);
                }
                i += 2;
            }
            _ => {
                // Legacy (RediSearch 1.x: `[name, type, TEXT, ...]`):
                // first bare token is the field name. Consume one slot
                // so the loop picks up the real `type` key next.
                if i == 0 && legacy_name_candidate.is_none() {
                    legacy_name_candidate = Some(token);
                    i += 1;
                } else if BARE_FLAGS.contains(&lower.as_str())
                    || items
                        .get(i + 1)
                        .and_then(reply::text)
                        .is_none_or(|next| KNOWN_TOKENS.contains(&next.to_ascii_lowercase().as_str()))
                {
                    // A flag this parser does not track (`CASESENSITIVE`,
                    // `WITHSUFFIXTRIE`, …), or one followed by a token it
                    // knows: one slot. Skipping two here swallowed the next
                    // key, so a `SORTABLE` after `CASESENSITIVE` was lost.
                    i += 1;
                } else {
                    // An unknown key with its value.
                    i += 2;
                }
            }
        }
    }
    if field.name.is_empty()
        && let Some(name) = legacy_name_candidate
    {
        field.name = name;
    }
    if field.name.is_empty() {
        return None;
    }
    Some(field)
}

fn parse_field_definition_from_pairs(entries: Vec<(String, Value)>) -> Option<FieldSchema> {
    let mut field = FieldSchema::default();
    for (k, val) in entries {
        let key = k.to_ascii_lowercase();
        match key.as_str() {
            "identifier" if field.name.is_empty() => {
                field.name = reply::text(&val).unwrap_or_default();
            }
            "attribute" => {
                field.name = reply::text(&val).unwrap_or_default();
            }
            "type" => {
                field.kind_str = reply::text(&val).unwrap_or_default();
            }
            "weight" => field.weight = reply::text(&val).and_then(|s| s.parse().ok()),
            "separator" => field.separator = reply::text(&val),
            "sortable" => field.sortable = matches!(reply::int(&val), Some(n) if n != 0),
            "noindex" => field.no_index = matches!(reply::int(&val), Some(n) if n != 0),
            "nostem" => field.no_stem = matches!(reply::int(&val), Some(n) if n != 0),
            _ => {}
        }
    }
    if field.name.is_empty() {
        return None;
    }
    Some(field)
}

fn parse_info(value: &Value) -> Option<IndexInfo> {
    let entries = reply::pairs(value)?;
    let mut info = IndexInfo::default();
    for (k, val) in entries {
        let key = k.to_ascii_lowercase();
        match key.as_str() {
            "num_docs" => info.num_docs = reply::int(&val).unwrap_or_default().max(0) as u64,
            "max_doc_id" => info.max_doc_id = reply::int(&val).unwrap_or_default().max(0) as u64,
            "num_terms" => info.num_terms = reply::int(&val).unwrap_or_default().max(0) as u64,
            "num_records" => info.num_records = reply::int(&val).unwrap_or_default().max(0) as u64,
            // valkey-search indexes asynchronously too and spells the same
            // two facts `backfill_in_progress` / `backfill_complete_percent`;
            // without them a freshly created index there looks ready while
            // a search still answers from the part that is done.
            "indexing" | "backfill_in_progress" => info.indexing = matches!(reply::int(&val), Some(n) if n != 0),
            // Both legacy (RediSearch 1.x: `hash_indexing_failures`) and
            // modern (2.x: `indexing_failures` inside `gc_stats`/top-level)
            // spellings exist; accept either.
            "hash_indexing_failures" | "indexing_failures" => {
                info.indexing_failures = reply::int(&val).unwrap_or_default().max(0) as u64;
            }
            "inverted_sz_mb" => info.inverted_index_bytes = mib_to_bytes(&val),
            "vector_index_sz_mb" => info.vector_index_bytes = mib_to_bytes(&val),
            "doc_table_size_mb" => info.doc_table_bytes = mib_to_bytes(&val),
            "sortable_values_size_mb" => info.sortable_values_bytes = mib_to_bytes(&val),
            "key_table_size_mb" => info.key_table_bytes = mib_to_bytes(&val),
            "offset_vectors_sz_mb" => info.offset_vectors_bytes = mib_to_bytes(&val),
            "percent_indexed" | "backfill_complete_percent" => info.percent_indexed = reply::float(&val),
            "bytes_per_record_avg" => info.bytes_per_record_avg = reply::float(&val),
            "attributes" | "fields" => {
                if let Value::Array(items) = &val {
                    info.fields = items.iter().filter_map(parse_field_definition).collect();
                }
            }
            "index_definition" => {
                if let Some(def_entries) = reply::pairs(&val) {
                    for (dk, dv) in def_entries {
                        let dk = dk.to_ascii_lowercase();
                        match dk.as_str() {
                            "key_type" => {
                                info.key_type = reply::text(&dv).unwrap_or_default();
                            }
                            "prefixes" => {
                                if let Value::Array(items) = dv {
                                    info.prefixes = items.iter().filter_map(reply::text).collect();
                                }
                            }
                            "language" => {
                                info.language = reply::text(&dv);
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(info)
}

fn parse_search(value: &Value) -> Option<SearchResult> {
    let items = match value {
        Value::Array(items) => items,
        // RESP3 maps for FT.SEARCH appear in newer RediSearch — fall back
        // to looking up by key.
        Value::Map(_) => {
            return parse_search_map(value);
        }
        _ => return None,
    };
    let mut iter = items.iter();
    let total = iter.next().and_then(reply::int).unwrap_or_default().max(0) as u64;
    let mut hits = Vec::new();
    while let Some(id_val) = iter.next() {
        let doc_id: String = reply::text(id_val)?;
        let fields_val = iter.next();
        let fields = fields_val
            .and_then(reply::pairs)
            .map(|pairs| {
                pairs
                    .into_iter()
                    .map(|(k, v)| (k, reply::text(&v).unwrap_or_default()))
                    .collect()
            })
            .unwrap_or_default();
        hits.push(SearchHit { doc_id, fields });
    }
    Some(SearchResult { total, hits })
}

fn parse_search_map(value: &Value) -> Option<SearchResult> {
    let pairs = reply::pairs(value)?;
    let mut result = SearchResult::default();
    for (k, v) in pairs {
        let key = k.to_ascii_lowercase();
        match key.as_str() {
            "total_results" => result.total = reply::int(&v).unwrap_or_default().max(0) as u64,
            "results" => {
                if let Value::Array(items) = v {
                    for hit in items {
                        if let Some(hit_pairs) = reply::pairs(&hit) {
                            let mut sh = SearchHit::default();
                            for (hk, hv) in hit_pairs {
                                match hk.to_ascii_lowercase().as_str() {
                                    "id" => sh.doc_id = reply::text(&hv).unwrap_or_default(),
                                    "extra_attributes" | "values" => {
                                        if let Some(field_pairs) = reply::pairs(&hv) {
                                            sh.fields = field_pairs
                                                .into_iter()
                                                .map(|(fk, fv)| (fk, reply::text(&fv).unwrap_or_default()))
                                                .collect();
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            result.hits.push(sh);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(result)
}

/// Locate the profile half of an `FT.PROFILE` reply: RESP3 maps carry a
/// "profile"-named entry, RESP2 replies are `[results, profile]`.
/// Anything else falls back to the whole value so at least the raw tree
/// is shown.
fn profile_section(value: &Value) -> &Value {
    match value {
        Value::Map(items) => items
            .iter()
            .find(|(k, _)| {
                reply::text(k)
                    .map(|s| s.to_ascii_lowercase().contains("profile"))
                    .unwrap_or(false)
            })
            .map(|(_, v)| v)
            .unwrap_or(value),
        Value::Array(items) if items.len() == 2 => &items[1],
        _ => value,
    }
}

/// Render any reply value as an indented tree. Arrays that look like
/// flat key/value pair lists become `key: value` lines; nested arrays
/// indent one level per depth.
pub(super) fn pretty_value(value: &Value, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    match value {
        Value::Array(items) | Value::Set(items) => {
            // `[label, scalar]` and alternating pair lists read best as lines.
            if let Some(pairs) = extract_scalar_pairs(items) {
                for (k, v) in pairs {
                    out.push_str(&format!("{indent}{k}: {v}\n"));
                }
                return;
            }
            if !items.is_empty()
                && items.len().is_multiple_of(2)
                && items.chunks(2).all(|pair| reply::text(&pair[0]).is_some())
            {
                for pair in items.chunks(2) {
                    let key = reply::text(&pair[0]).unwrap_or_default();
                    match reply::text(&pair[1]) {
                        Some(s) => out.push_str(&format!("{indent}{key}: {s}\n")),
                        None => {
                            out.push_str(&format!("{indent}{key}:\n"));
                            pretty_value(&pair[1], depth + 1, out);
                        }
                    }
                }
                return;
            }
            for item in items {
                match reply::text(item) {
                    Some(s) => out.push_str(&format!("{indent}{s}\n")),
                    None => pretty_value(item, depth + 1, out),
                }
            }
        }
        Value::Map(items) => {
            for (k, v) in items {
                let key = reply::text(k).unwrap_or_default();
                match reply::text(v) {
                    Some(s) => out.push_str(&format!("{indent}{key}: {s}\n")),
                    None => {
                        out.push_str(&format!("{indent}{key}:\n"));
                        pretty_value(v, depth + 1, out);
                    }
                }
            }
        }
        other => {
            if let Some(s) = reply::text(other) {
                out.push_str(&format!("{indent}{s}\n"));
            }
        }
    }
}

/// `[k, v, k, v, …]` with every element a scalar — the flat pair shape
/// profile entries use. `None` when anything nests or the arity is odd.
fn extract_scalar_pairs(items: &[Value]) -> Option<Vec<(String, String)>> {
    if items.is_empty() || !items.len().is_multiple_of(2) {
        return None;
    }
    items
        .chunks(2)
        .map(|pair| Some((reply::text(&pair[0])?, reply::text(&pair[1])?)))
        .collect()
}

pub(super) fn parse_aggregate(value: &Value) -> Option<AggregateResult> {
    let items = match value {
        Value::Array(items) => items,
        _ => return None,
    };
    let mut iter = items.iter();
    let total = iter.next().and_then(reply::int).unwrap_or_default().max(0) as u64;
    let mut rows = Vec::new();
    for row_val in iter {
        if let Some(pairs) = reply::pairs(row_val) {
            rows.push(
                pairs
                    .into_iter()
                    .map(|(k, v)| (k, reply::text(&v).unwrap_or_default()))
                    .collect(),
            );
        }
    }
    Some(AggregateResult { total, rows })
}

#[cfg(test)]
mod tests {

    #[test]
    fn nostem_comes_before_sortable() {
        let field = CreateFieldSpec {
            name: "title".to_string(),
            field_type: "TEXT".to_string(),
            sortable: true,
            no_stem: true,
            no_index: false,
        };
        let mut c = redis::cmd("FT.ALTER");
        push_field_options(&mut c, &field);
        let words: Vec<String> = c
            .args_iter()
            .filter_map(|arg| match arg {
                redis::Arg::Simple(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(words, ["FT.ALTER", "title", "TEXT", "NOSTEM", "SORTABLE"]);
    }

    use super::*;
    use redis::Arg;

    fn bs(s: &str) -> Value {
        Value::BulkString(s.as_bytes().to_vec())
    }

    fn args(c: &Cmd) -> Vec<Vec<u8>> {
        c.args_iter()
            .map(|a| match a {
                Arg::Simple(bytes) => bytes.to_vec(),
                // `Arg` is non-exhaustive; a cursor never appears here.
                _ => Vec::new(),
            })
            .collect()
    }

    fn position(args: &[Vec<u8>], word: &str) -> usize {
        args.iter()
            .position(|a| a == word.as_bytes())
            .unwrap_or_else(|| panic!("{word} missing from {args:?}"))
    }

    #[test]
    fn search_cmd_binds_params_binary_safe_before_dialect() {
        let blob = vec![0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00];
        let opts = SearchOptions {
            limit: (0, 10),
            dialect: Some(2),
            params: vec![("BLOB".to_string(), blob.clone()), ("k".to_string(), b"3".to_vec())],
            ..Default::default()
        };
        let a = args(&search_cmd("idx", "*=>[KNN $k @v $BLOB]", &opts));
        assert_eq!(a[0], b"FT.SEARCH");
        let p = position(&a, "PARAMS");
        assert_eq!(a[p + 1], b"4", "nargs counts names and values");
        assert_eq!(a[p + 2], b"BLOB");
        assert_eq!(a[p + 3], blob, "the blob goes out byte for byte");
        assert_eq!(a[p + 4], b"k");
        assert_eq!(a[p + 5], b"3");
        let d = position(&a, "DIALECT");
        assert!(d > p, "DIALECT trails PARAMS");
        assert_eq!(a[d + 1], b"2");
        assert!(position(&a, "LIMIT") < p, "PARAMS comes after the option clauses");
    }

    /// A KNN query is only in distance order if it asks: RediSearch sorts by
    /// the document's score otherwise, and under a `*` filter every document
    /// scores the same — so the order is the index's, not the metric's.
    /// `SORTBY <distance field>` is how the caller says which it wants, and
    /// it has to reach the wire ahead of `PARAMS` like the other clauses.
    #[test]
    fn a_knn_query_can_ask_for_distance_order() {
        let opts = SearchOptions {
            limit: (0, 10),
            dialect: Some(2),
            params: vec![("BLOB".to_string(), vec![0, 0, 128, 63])],
            sort_by: Some("dist".to_string()),
            ..Default::default()
        };
        let a = args(&search_cmd("idx", "*=>[KNN 2 @v $BLOB AS dist]", &opts));
        let sort = position(&a, "SORTBY");
        assert_eq!(a[sort + 1], b"dist");
        assert!(sort < position(&a, "PARAMS"), "SORTBY is an option clause: {a:?}");
        assert!(
            !a.iter().any(|x| x == b"DESC"),
            "ascending is nearest-first and the default: {a:?}"
        );
    }

    /// valkey-search's aggregate pipeline reads only what `LOAD` put in its
    /// working set — a SORTABLE field is no shortcut there, as it is on
    /// RediSearch — so on Valkey the grouped and reduced fields are loaded
    /// first, once each, ahead of GROUPBY. RediSearch is sent none: there
    /// LOAD would read the hash a SORTABLE field spares. Found by the
    /// valkey-bundle lane the day its image carried search 1.2 and the
    /// aggregate stopped being skipped: one bucket, `count 2`, no `kind`.
    #[test]
    fn valkey_search_is_told_to_load_the_fields_it_groups_and_reduces() {
        let opts = AggregateOptions {
            group_by: vec!["kind".to_string()],
            reducer: Some(ReducerSpec {
                func: Some(ReducerFn::Sum),
                args: vec!["n".to_string()],
                alias: Some("total".to_string()),
            }),
            ..Default::default()
        };
        let a = args(&aggregate_cmd("idx", "@title:hello", &opts, true));
        let load = position(&a, "LOAD");
        assert_eq!(
            &a[load..load + 4],
            [b"LOAD".to_vec(), b"2".to_vec(), b"@kind".to_vec(), b"@n".to_vec()]
        );
        assert!(load < position(&a, "GROUPBY"), "{a:?}");
        let a = args(&aggregate_cmd("idx", "@title:hello", &opts, false));
        assert!(
            !a.iter().any(|x| x == b"LOAD"),
            "RediSearch reads SORTABLE fields unasked: {a:?}"
        );

        // A field grouped and reduced over is loaded once; a percentile and a
        // name already sigiled are passed as written.
        let opts = AggregateOptions {
            group_by: vec!["kind".to_string()],
            reducer: Some(ReducerSpec {
                func: Some(ReducerFn::Min),
                args: vec!["@kind".to_string(), "0.5".to_string()],
                alias: None,
            }),
            ..Default::default()
        };
        let a = args(&aggregate_cmd("idx", "*", &opts, true));
        let load = position(&a, "LOAD");
        assert_eq!(&a[load..load + 3], [b"LOAD".to_vec(), b"1".to_vec(), b"@kind".to_vec()]);
        let reduce = position(&a, "REDUCE");
        assert_eq!(&a[reduce + 3..reduce + 5], [b"@kind".to_vec(), b"0.5".to_vec()]);
        // Nothing grouped, nothing to load.
        let a = args(&aggregate_cmd("idx", "*", &AggregateOptions::default(), true));
        assert!(!a.iter().any(|x| x == b"LOAD"), "{a:?}");
    }

    #[test]
    fn no_params_means_no_params_clause() {
        let search = args(&search_cmd("idx", "*", &SearchOptions::default()));
        let aggregate = args(&aggregate_cmd("idx", "*", &AggregateOptions::default(), false));
        let explain = args(&explain_cmd("idx", "*", &[], None));
        let profile = args(&profile_cmd("idx", false, "*", &[], None));
        for a in [search, aggregate, explain, profile] {
            assert!(!a.iter().any(|x| x == b"PARAMS"), "{a:?}");
            assert!(!a.iter().any(|x| x == b"DIALECT"), "{a:?}");
        }
    }

    #[test]
    fn aggregate_explain_and_profile_carry_params_and_dialect() {
        let params = vec![("q".to_string(), vec![1, 2, 3, 4])];
        let aggregate = args(&aggregate_cmd(
            "idx",
            "*=>[KNN 2 @v $q]",
            &AggregateOptions {
                limit: Some((0, 5)),
                dialect: Some(2),
                params: params.clone(),
                ..Default::default()
            },
            false,
        ));
        let explain = args(&explain_cmd("idx", "*=>[KNN 2 @v $q]", &params, Some(2)));
        let profile = args(&profile_cmd("idx", true, "*=>[KNN 2 @v $q]", &params, Some(2)));
        assert_eq!(
            &profile[..4],
            [
                b"FT.PROFILE".to_vec(),
                b"idx".to_vec(),
                b"AGGREGATE".to_vec(),
                b"QUERY".to_vec()
            ]
        );
        for a in [aggregate, explain, profile] {
            let p = position(&a, "PARAMS");
            assert_eq!(a[p + 1], b"2");
            assert_eq!(a[p + 2], b"q");
            assert_eq!(a[p + 3], [1, 2, 3, 4]);
            assert_eq!(a[position(&a, "DIALECT") + 1], b"2");
        }
    }

    /// What valkey-search's `FT.INFO` says mid-backfill, in its own words,
    /// read into the same two fields RediSearch's `indexing` /
    /// `percent_indexed` fill.
    #[test]
    fn valkey_search_backfill_is_read_as_indexing_progress() {
        let raw = Value::Array(vec![
            bs("num_docs"),
            Value::Int(21),
            bs("backfill_in_progress"),
            Value::Int(1),
            bs("backfill_complete_percent"),
            bs("0.420000"),
            bs("mutation_queue_size"),
            Value::Int(0),
            bs("state"),
            bs("backfill_in_progress"),
        ]);
        let info = parse_info(&raw).expect("parse failed");
        assert!(info.indexing, "a backfill in progress is indexing");
        assert_eq!(info.percent_indexed, Some(0.42));

        let done = Value::Array(vec![
            bs("backfill_in_progress"),
            Value::Int(0),
            bs("backfill_complete_percent"),
            bs("1.000000"),
        ]);
        let info = parse_info(&done).expect("parse failed");
        assert!(!info.indexing);
        assert_eq!(info.percent_indexed, Some(1.0));
    }

    #[test]
    fn info_sizes_convert_from_mebibytes_and_add_up() {
        let raw = Value::Array(vec![
            bs("num_docs"),
            Value::Int(1),
            bs("inverted_sz_mb"),
            bs("0.5"),
            bs("doc_table_size_mb"),
            Value::Double(0.25),
            bs("vector_index_sz_mb"),
            bs("2"),
            bs("percent_indexed"),
            bs("0.75"),
        ]);
        let info = parse_info(&raw).expect("parse failed");
        assert_eq!(info.inverted_index_bytes, Some(524_288));
        assert_eq!(info.doc_table_bytes, Some(262_144));
        assert_eq!(info.vector_index_bytes, Some(2_097_152));
        assert_eq!(info.sortable_values_bytes, None);
        assert_eq!(info.index_bytes(), Some(524_288 + 262_144 + 2_097_152));
        assert_eq!(info.percent_indexed, Some(0.75));
        assert_eq!(IndexInfo::default().index_bytes(), None, "nothing reported, no total");
    }

    #[test]
    fn spellcheck_reads_both_reply_shapes_best_first() {
        let resp2 = Value::Array(vec![Value::Array(vec![
            bs("TERM"),
            bs("helo"),
            Value::Array(vec![
                Value::Array(vec![bs("0.25"), bs("help")]),
                Value::Array(vec![bs("0.5"), bs("hello")]),
            ]),
        ])]);
        let parsed = parse_spellcheck(&resp2);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].term, "helo");
        assert_eq!(parsed[0].suggestions[0], ("hello".to_string(), 0.5));
        assert_eq!(parsed[0].suggestions[1], ("help".to_string(), 0.25));

        let resp3 = Value::Map(vec![(
            bs("results"),
            Value::Map(vec![
                (
                    bs("helo"),
                    Value::Array(vec![Value::Map(vec![(bs("hello"), Value::Double(0.5))])]),
                ),
                (bs("known"), Value::Array(vec![])),
            ]),
        )]);
        let parsed = parse_spellcheck(&resp3);
        assert_eq!(parsed.len(), 1, "a term with no suggestions is dropped");
        assert_eq!(parsed[0].suggestions, vec![("hello".to_string(), 0.5)]);
    }

    #[test]
    fn tag_values_are_escaped_for_the_query_syntax() {
        assert_eq!(escape_tag_value("plain"), "plain");
        assert_eq!(escape_tag_value("hello world"), "hello\\ world");
        assert_eq!(escape_tag_value("a-b.c"), "a\\-b\\.c");
    }

    #[test]
    fn parses_modern_info_with_attributes() {
        // Minimal but realistic FT.INFO response.
        let raw = Value::Array(vec![
            bs("index_name"),
            bs("idx:posts"),
            bs("num_docs"),
            Value::Int(42),
            bs("attributes"),
            Value::Array(vec![
                Value::Array(vec![
                    bs("identifier"),
                    bs("title"),
                    bs("attribute"),
                    bs("title"),
                    bs("type"),
                    bs("TEXT"),
                    bs("WEIGHT"),
                    bs("2"),
                    bs("SORTABLE"),
                ]),
                Value::Array(vec![
                    bs("identifier"),
                    bs("tags"),
                    bs("attribute"),
                    bs("tags"),
                    bs("type"),
                    bs("TAG"),
                    bs("SEPARATOR"),
                    bs(","),
                    // A flag the parser does not track, then one it does:
                    // one slot each.
                    bs("CASESENSITIVE"),
                    bs("SORTABLE"),
                ]),
            ]),
            bs("index_definition"),
            Value::Array(vec![
                bs("key_type"),
                bs("HASH"),
                bs("prefixes"),
                Value::Array(vec![bs("post:")]),
            ]),
        ]);
        let info = parse_info(&raw).expect("parse failed");
        assert_eq!(info.num_docs, 42);
        assert_eq!(info.fields.len(), 2);
        let title = &info.fields[0];
        assert_eq!(title.name.as_str(), "title");
        assert_eq!(title.kind(), FieldKind::Text);
        assert!(title.sortable);
        assert_eq!(title.weight, Some(2.0));
        let tags = &info.fields[1];
        assert_eq!(tags.kind(), FieldKind::Tag);
        assert_eq!(tags.separator.as_ref().map(|s| s.as_ref()), Some(","));
        assert!(tags.sortable, "SORTABLE after an unknown flag is still read");
        assert_eq!(info.key_type.as_str(), "HASH");
        assert_eq!(info.prefixes, vec![String::from("post:")]);
    }

    #[test]
    fn parses_legacy_fields_alias() {
        // RediSearch 1.x used `fields` instead of `attributes` and a bare
        // string as the first element.
        let raw = Value::Array(vec![
            bs("fields"),
            Value::Array(vec![Value::Array(vec![
                bs("title"),
                bs("type"),
                bs("TEXT"),
                bs("WEIGHT"),
                bs("1"),
            ])]),
        ]);
        let info = parse_info(&raw).expect("parse failed");
        assert_eq!(info.fields.len(), 1);
        assert_eq!(info.fields[0].name.as_str(), "title");
        assert_eq!(info.fields[0].kind(), FieldKind::Text);
    }

    #[test]
    fn parses_search_response() {
        let raw = Value::Array(vec![
            Value::Int(2),
            bs("post:1"),
            Value::Array(vec![bs("title"), bs("hello"), bs("body"), bs("world")]),
            bs("post:7"),
            Value::Array(vec![bs("title"), bs("foo")]),
        ]);
        let r = parse_search(&raw).expect("parse failed");
        assert_eq!(r.total, 2);
        assert_eq!(r.hits.len(), 2);
        assert_eq!(r.hits[0].doc_id.as_str(), "post:1");
        assert_eq!(r.hits[0].fields.len(), 2);
        assert_eq!(r.hits[0].fields[0].0.as_str(), "title");
        assert_eq!(r.hits[0].fields[0].1.as_str(), "hello");
    }

    #[test]
    fn parses_aggregate_response() {
        let raw = Value::Array(vec![
            Value::Int(3),
            Value::Array(vec![bs("tag"), bs("rust"), bs("cnt"), bs("12")]),
            Value::Array(vec![bs("tag"), bs("go"), bs("cnt"), bs("7")]),
            Value::Array(vec![bs("tag"), bs("zig"), bs("cnt"), bs("3")]),
        ]);
        let r = parse_aggregate(&raw).expect("parse failed");
        assert_eq!(r.total, 3);
        assert_eq!(r.rows.len(), 3);
        assert_eq!(r.rows[0][0], (String::from("tag"), String::from("rust")));
        assert_eq!(r.rows[0][1], (String::from("cnt"), String::from("12")));
    }

    #[test]
    fn reducer_arity_is_correct() {
        assert_eq!(ReducerFn::Count.arity(), 0);
        assert_eq!(ReducerFn::Sum.arity(), 1);
        assert_eq!(ReducerFn::Quantile.arity(), 2);
        assert_eq!(ReducerFn::FirstValue.arity(), 1);
    }

    #[test]
    fn profile_section_and_pretty_printer() {
        // RESP2 shape: [results, profile]. The profile mixes flat pair
        // lists with nested iterator arrays.
        let raw = Value::Array(vec![
            Value::Array(vec![Value::Int(0)]),
            Value::Array(vec![
                Value::Array(vec![bs("Total profile time"), bs("0.5")]),
                Value::Array(vec![
                    bs("Iterators profile"),
                    Value::Array(vec![bs("Type"), bs("UNION"), bs("Time"), bs("0.2")]),
                ]),
            ]),
        ]);
        let mut out = String::new();
        pretty_value(profile_section(&raw), 0, &mut out);
        assert!(out.contains("Total profile time: 0.5"), "{out}");
        assert!(out.contains("Type: UNION"), "{out}");

        // RESP3 shape: a map with a Profile entry.
        let raw = Value::Map(vec![
            (bs("Results"), Value::Array(vec![Value::Int(0)])),
            (bs("Profile"), Value::Map(vec![(bs("Total profile time"), bs("1.25"))])),
        ]);
        let mut out = String::new();
        pretty_value(profile_section(&raw), 0, &mut out);
        assert!(out.contains("Total profile time: 1.25"), "{out}");
    }

    #[test]
    fn is_numeric_literal_basic() {
        assert!(is_numeric_literal("0.5"));
        assert!(is_numeric_literal("-12"));
        assert!(is_numeric_literal("3.14e10"));
        assert!(!is_numeric_literal("hello"));
        assert!(!is_numeric_literal("@field"));
    }
}
