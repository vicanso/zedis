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

//! Redis key type taxonomy ([`KeyType`], [`ModuleTypeId`], and module type
//! interning) plus display codes, SCAN type names, create seeds, and theme
//! palette colors.

use super::ProbKind;
use gpui::{Hsla, SharedString, rgb};
use std::sync::RwLock;

/// A key type Zedis has no viewer for, identified by the raw `TYPE` reply
/// (`graphdata`, `TairHash-`, …). The name is interned once per process so
/// [`KeyType`] stays `Copy` for the key-tree snapshot; `name()` reads it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleTypeId(u16);

/// Every module type name seen so far; the index is the id. Module type
/// names are a small fixed set per server, so the leak is bounded.
static MODULE_TYPE_NAMES: RwLock<Vec<&'static str>> = RwLock::new(Vec::new());

/// The id for a raw `TYPE` name, registering it on first sight.
pub fn intern_module_type(name: &str) -> ModuleTypeId {
    if let Ok(names) = MODULE_TYPE_NAMES.read()
        && let Some(ix) = names.iter().position(|n| *n == name)
    {
        return ModuleTypeId(ix as u16);
    }
    let mut names = MODULE_TYPE_NAMES
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(ix) = names.iter().position(|n| *n == name) {
        return ModuleTypeId(ix as u16);
    }
    names.push(Box::leak(name.to_string().into_boxed_str()));
    ModuleTypeId((names.len() - 1) as u16)
}

impl ModuleTypeId {
    /// The raw `TYPE` name this id stands for.
    pub fn name(self) -> &'static str {
        MODULE_TYPE_NAMES
            .read()
            .ok()
            .and_then(|names| names.get(self.0 as usize).copied())
            .unwrap_or("")
    }

    /// The id as a number — for an `Action` payload, which must be `Copy`
    /// and serializable.
    pub fn raw(self) -> u16 {
        self.0
    }

    pub fn from_raw(raw: u16) -> Self {
        Self(raw)
    }
}

/// Redis key types: string, list, set, zset, hash, stream, array, and vectorset
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum KeyType {
    #[default]
    Unknown,
    String,
    List,
    Set,
    Zset,
    Hash,
    Stream,
    Array,
    Vectorset,
    Channel,
    Json,
    TimeSeries,
    Probabilistic(ProbKind),
    /// A module type without a viewer — see [`ModuleTypeId`].
    Module(ModuleTypeId),
}

impl KeyType {
    /// Returns the abbreviated string representation of the key type
    pub fn as_str(&self) -> &'static str {
        match self {
            KeyType::String => "STR",
            KeyType::List => "LIST",
            KeyType::Hash => "HASH",
            KeyType::Set => "SET",
            KeyType::Zset => "ZSET",
            KeyType::Stream => "STRM",
            KeyType::Array => "ARR",
            KeyType::Vectorset => "VEC",
            KeyType::Channel => "CHANNEL",
            KeyType::Json => "JSON",
            KeyType::TimeSeries => "TS",
            KeyType::Probabilistic(kind) => kind.prefix(),
            KeyType::Module(id) => id.name(),
            KeyType::Unknown => "",
        }
    }

    /// The short code the type badge shows: the fixed codes for known
    /// types, a trimmed upper-case prefix of the raw name for a module type
    /// (`TairHash-` → `TAIRHA`).
    pub fn badge_code(&self) -> SharedString {
        match self {
            KeyType::Module(id) => id
                .name()
                .trim_matches('-')
                .chars()
                .take(6)
                .collect::<String>()
                .to_uppercase()
                .into(),
            other => other.as_str().into(),
        }
    }

    /// Whether this key type satisfies a type-filter selection of `want`.
    /// Exact match, except a probabilistic filter matches every sketch
    /// kind — the menu offers one "Probabilistic" entry, not five.
    pub fn matches_filter(self, want: KeyType) -> bool {
        matches!((self, want), (KeyType::Probabilistic(_), KeyType::Probabilistic(_))) || self == want
    }

    /// The lowercase Redis `TYPE` name for native types, used with
    /// `SCAN ... TYPE`. `None` for module/derived types (JSON, TimeSeries,
    /// Vector, Probabilistic, Channel) that have no native-type SCAN filter.
    pub fn scan_type_name(self) -> Option<&'static str> {
        match self {
            KeyType::String => Some("string"),
            KeyType::List => Some("list"),
            KeyType::Set => Some("set"),
            KeyType::Zset => Some("zset"),
            KeyType::Hash => Some("hash"),
            KeyType::Stream => Some("stream"),
            KeyType::Array => Some("array"),
            _ => None,
        }
    }

    /// Returns the Redis command used to create a key of this type.
    pub fn create_command(&self) -> &'static str {
        match self {
            KeyType::String => "SET",
            // `RPUSH` keeps the rows in the order they were entered. `LPUSH`
            // would store a multi-element create backwards.
            KeyType::List => "RPUSH",
            KeyType::Set => "SADD",
            KeyType::Zset => "ZADD",
            KeyType::Hash => "HSET",
            KeyType::Stream => "XADD",
            KeyType::Array => "ARINSERT",
            KeyType::Json => "JSON.SET",
            _ => "",
        }
    }

    /// Returns the minimal seed arguments required to create a key of this type.
    pub fn seed_args(&self) -> Vec<&'static str> {
        match self {
            KeyType::String => vec![""],
            KeyType::List => vec!["item"],
            KeyType::Set => vec!["member"],
            KeyType::Zset => vec!["1", "member"],
            KeyType::Hash => vec!["field", "value"],
            KeyType::Stream => vec!["*", "field", "value"],
            KeyType::Array => vec!["item"],
            KeyType::Json => vec!["$", "{}"],
            _ => vec![],
        }
    }

    /// Returns the color associated with this key type for UI display, in the
    /// light or the dark theme.
    ///
    /// Desaturated palette: the type badge repeats down every key-tree row,
    /// so vivid fills stack into a noisy color column that competes with the
    /// key names. Lower saturation keeps types distinguishable by hue while
    /// letting the names lead.
    ///
    /// Two sets, because one could not serve both themes: the values that
    /// read on a dark row were 2.3–3.0:1 on a light one. Each is at least
    /// 4.5:1 on the row it is hardest to read on — the selected row,
    /// `#e2e2e2` in light and `#222222` in dark — and the test below holds
    /// a new or retuned color to that.
    pub fn color(&self, dark: bool) -> Hsla {
        let (light, dark_value) = match self {
            KeyType::String => (0x3c649f, 0x6e8cb9),           // Blue
            KeyType::List => (0x923fa6, 0xae75bd),             // Purple
            KeyType::Hash => (0x805d28, 0xb88f51),             // Orange
            KeyType::Set => (0x296b6b, 0x5aafaf),              // Cyan
            KeyType::Zset => (0xb23838, 0xc77575),             // Red
            KeyType::Stream => (0x386f2a, 0x5b9b4b),           // Green
            KeyType::Array => (0x4b4fb5, 0x8c93e8),            // Indigo
            KeyType::Vectorset => (0x9f3c78, 0xbd75a0),        // Pink
            KeyType::TimeSeries => (0x316981, 0x5a96af),       // Teal
            KeyType::Probabilistic(_) => (0x8b42ae, 0xa879be), // Violet
            _ => (0x735e5e, 0x8a8a8a),                         // Gray
        };
        rgb(if dark { dark_value } else { light }).into()
    }
}

/// Converts a string representation to a KeyType
impl From<&str> for KeyType {
    fn from(value: &str) -> Self {
        match value {
            "list" => KeyType::List,
            "set" => KeyType::Set,
            "zset" => KeyType::Zset,
            "hash" => KeyType::Hash,
            "stream" => KeyType::Stream,
            "array" => KeyType::Array,
            "vectorset" => KeyType::Vectorset,
            "string" => KeyType::String,
            "ReJSON-RL" => KeyType::Json,
            "json" => KeyType::Json,
            "TSDB-TYPE" => KeyType::TimeSeries,
            "MBbloom--" => KeyType::Probabilistic(ProbKind::Bloom),
            "MBbloomCF" => KeyType::Probabilistic(ProbKind::Cuckoo),
            "CMSk-TYPE" => KeyType::Probabilistic(ProbKind::CountMinSketch),
            "TopK-TYPE" => KeyType::Probabilistic(ProbKind::TopK),
            "TDIS-TYPE" => KeyType::Probabilistic(ProbKind::TDigest),
            // `TYPE` answers "none" for a missing key; anything else the
            // server names is a module type Zedis has no viewer for.
            "none" | "" => KeyType::Unknown,
            other => KeyType::Module(intern_module_type(other)),
        }
    }
}
