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

//! Data structures for RediSearch (`FT.*`) schemas, queries, and results.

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
