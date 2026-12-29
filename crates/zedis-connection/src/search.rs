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
//! transports — the parsers in `parse` intentionally accept multiple shapes
//! and silently ignore unknown keys rather than fail the whole call,
//! since module upgrades shouldn't break the GUI.

use crate::error::Error;

mod cursor;
mod hybrid;
mod index;
mod parse;
mod query;
mod types;

#[cfg(test)]
mod tests;

type Result<T, E = Error> = std::result::Result<T, E>;

use parse::{parse_aggregate, pretty_value};
use query::{aggregate_cmd_with_cursor, push_params};

pub use cursor::{AggregateCursorResult, ft_aggregate_cursor, ft_cursor_del, ft_cursor_read};
pub use hybrid::{ft_hybrid, ft_hybrid_with_params, ft_profile_hybrid};
pub use index::{ft_alter_add, ft_create, ft_dropindex, ft_info, ft_list};
pub use query::{escape_tag_value, ft_aggregate, ft_explain, ft_profile, ft_search, ft_spellcheck, ft_tagvals};
pub use types::{
    AggregateOptions, AggregateResult, CreateFieldSpec, CreateIndexOptions, FieldKind, FieldSchema, IndexInfo,
    ReducerFn, ReducerSpec, SearchHit, SearchOptions, SearchResult, SpellingSuggestion,
};
