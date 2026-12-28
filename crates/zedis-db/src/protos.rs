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

use super::pattern_match::{RuleIndex, RuleSpec};
use super::{PROTO_TABLE, get_database};
use crate::error::Error;
#[cfg(target_family = "wasm")]
use crate::mem_store::{ReadableDatabase, ReadableTable};
use dashmap::DashMap;
use prost_reflect::{DescriptorPool, DynamicMessage};
#[cfg(any(target_family = "wasm", test))]
use protox::file::{ChainFileResolver, File, FileResolver, GoogleFileResolver};
#[cfg(not(target_family = "wasm"))]
use redb::{ReadableDatabase, ReadableTable};
use serde::{Deserialize, Serialize};
#[cfg(not(target_family = "wasm"))]
use std::fs;
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard};
#[cfg(not(target_family = "wasm"))]
use tempfile::TempDir;
use tracing::{info, warn};
#[cfg(not(target_family = "wasm"))]
use zedis_core::fs::resolve_path;

pub use super::pattern_match::MatchMode;

type Result<T, E = Error> = std::result::Result<T, E>;

static PROTO_INDEX: LazyLock<RuleIndex<ProtoConfig, ()>> = LazyLock::new(RuleIndex::new);
static STORE_LOCK: Mutex<()> = Mutex::new(());

fn lock_store() -> MutexGuard<'static, ()> {
    STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Compiled descriptor pools of viewers whose schema is inline text, with the
/// message to decode, by viewer id — dropped when the viewer is saved or
/// deleted. Every key a viewer matches used to cost a database read, a temp
/// directory and a full `protox` compile. A schema that names a `.proto` file
/// on disk is still compiled on every use: the file can change under it.
static PROTO_POOL_CACHE: LazyLock<DashMap<String, (DescriptorPool, String)>> = LazyLock::new(DashMap::new);
/// One saved proto viewer.
///
/// `#[serde(default)]` is the upgrade contract every value this crate stores in
/// redb follows: a row written by an earlier build must still deserialize after
/// a field is added, because the loaders below skip what they cannot read — and
/// a decoder definition the user typed is not something a version bump gets to
/// drop. New fields are therefore always optional or defaulted.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProtoConfig {
    pub server_id: String,
    pub name: String,
    pub match_pattern: String,
    pub mode: MatchMode,
    pub includes: Option<String>,
    pub content: Option<String>,
    pub target_message: Option<String>,
}

fn proto_to_json(pool: &DescriptorPool, message_name: &str, bytes: &[u8]) -> Result<String> {
    let message_descriptor = pool.get_message_by_name(message_name).ok_or(Error::Invalid {
        message: "message not found".to_string(),
    })?;

    let dynamic_msg = DynamicMessage::decode(message_descriptor, bytes)?;

    let json_output = serde_json::to_string_pretty(&dynamic_msg)?;

    Ok(json_output)
}

/// Whether a viewer's schema is a path to a `.proto` file rather than the
/// schema text itself.
fn names_a_proto_file(content: &str) -> bool {
    Path::new(content)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("proto"))
}

#[cfg(not(target_family = "wasm"))]
fn parse_protobuf(content: &str, includes: &str) -> Result<(DescriptorPool, Vec<String>)> {
    if content.is_empty() {
        return Err(Error::Invalid {
            message: "content is empty".to_string(),
        });
    }
    let temp_dir = TempDir::new()?;
    let temp_path = temp_dir.path();
    let mut files = Vec::new();
    let mut dirs = includes
        .split(",")
        .map(|item| Path::new(&resolve_path(item)).to_path_buf())
        .collect::<Vec<_>>();
    if names_a_proto_file(content) {
        let file = resolve_path(content);
        let file_path = Path::new(&file);
        if !file_path.exists() {
            return Err(Error::Invalid {
                message: "proto file not found".to_string(),
            });
        }
        files.push(file_path.to_path_buf());
        if let Some(parent) = file_path.parent() {
            dirs.push(parent.to_path_buf());
        }
    } else {
        let file_path = temp_path.join("main.proto");
        fs::write(&file_path, content)?;
        files.push(file_path);
        dirs.push(temp_path.to_path_buf());
    }
    let file_descriptor_set = protox::compile(files, dirs)?;
    let pool = prost_reflect::DescriptorPool::from_file_descriptor_set(file_descriptor_set)?;
    Ok(with_message_names(pool))
}

/// The name a page's inline schema is compiled under.
#[cfg(any(target_family = "wasm", test))]
const INLINE_SCHEMA: &str = "main.proto";

/// The schema text itself, as the one file a page has.
#[cfg(any(target_family = "wasm", test))]
struct InlineSchema(String);

#[cfg(any(target_family = "wasm", test))]
impl FileResolver for InlineSchema {
    fn open_file(&self, name: &str) -> std::result::Result<File, protox::Error> {
        if name == INLINE_SCHEMA {
            File::from_source(name, &self.0)
        } else {
            Err(protox::Error::file_not_found(name))
        }
    }
}

/// [`parse_protobuf`] in a page: the schema is the text it was handed,
/// compiled in memory with the well-known `google/protobuf/*.proto` types
/// beside it and nothing else to import — a page has no directory to look
/// in, so `includes` names nothing there, and a path to a `.proto` file is
/// refused rather than read.
#[cfg(target_family = "wasm")]
fn parse_protobuf(content: &str, _includes: &str) -> Result<(DescriptorPool, Vec<String>)> {
    if content.is_empty() {
        return Err(Error::Invalid {
            message: "content is empty".to_string(),
        });
    }
    if names_a_proto_file(content) {
        return Err(Error::Invalid {
            message: "a page cannot read a .proto file by its path: paste the schema, or choose the file".to_string(),
        });
    }
    compile_inline(content)
}

/// Compile schema text in memory, the well-known types importable.
#[cfg(any(target_family = "wasm", test))]
fn compile_inline(content: &str) -> Result<(DescriptorPool, Vec<String>)> {
    let mut resolver = ChainFileResolver::new();
    resolver.add(InlineSchema(content.to_string()));
    resolver.add(GoogleFileResolver::new());
    let mut compiler = protox::Compiler::with_file_resolver(resolver);
    compiler.include_imports(true);
    compiler.open_file(INLINE_SCHEMA)?;
    let pool = DescriptorPool::from_file_descriptor_set(compiler.file_descriptor_set())?;
    Ok(with_message_names(pool))
}

/// A compiled pool and the full names of the messages it declares.
fn with_message_names(pool: DescriptorPool) -> (DescriptorPool, Vec<String>) {
    let messages = pool
        .all_messages()
        .map(|message| message.full_name().to_string())
        .collect::<Vec<_>>();
    (pool, messages)
}

pub struct ProtoManager;

impl ProtoManager {
    fn to_spec(id: String, mut config: ProtoConfig) -> RuleSpec<ProtoConfig, ()> {
        config.content = None;
        RuleSpec {
            id,
            server_id: config.server_id.clone(),
            mode: config.mode.clone(),
            pattern: config.match_pattern.clone(),
            raw: config,
            payload: Some(()),
        }
    }

    fn read_specs_from_db() -> Result<(Vec<RuleSpec<ProtoConfig, ()>>, usize)> {
        let db = get_database()?;
        let read_txn = db.begin_read()?;
        let table = read_txn.open_table(PROTO_TABLE)?;

        let mut specs = Vec::new();
        let mut skipped = 0usize;
        for item in table.iter()? {
            let (key, value) = item?;
            let id = key.value();
            // A row this build cannot read is skipped and left on disk, never
            // deleted — it holds a definition the user wrote, and a later build
            // may well read it again. Skipping per row also stops one bad entry
            // from hiding every entry after it, which propagating here did.
            let config: ProtoConfig = match serde_json::from_slice(value.value()) {
                Ok(c) => c,
                Err(e) => {
                    warn!(id, error = %e, "unreadable proto entry, skipped");
                    skipped += 1;
                    continue;
                }
            };
            if config.name.is_empty() {
                warn!(id, "incomplete proto entry, skipped");
                skipped += 1;
                continue;
            }
            info!(
                id,
                name = config.name,
                server_id = config.server_id,
                match_pattern = config.match_pattern,
                "load proto"
            );
            specs.push(Self::to_spec(id.to_string(), config));
        }
        Ok((specs, skipped))
    }

    fn reload_locked(_guard: &MutexGuard<'_, ()>) -> Result<()> {
        let mut skipped = 0usize;
        PROTO_INDEX.replace_with_loader::<Error>(|| {
            let (specs, row_skipped) = Self::read_specs_from_db()?;
            skipped = row_skipped;
            Ok(specs)
        })?;
        info!(count = PROTO_INDEX.len(), skipped, "load protos success");
        Ok(())
    }

    pub fn init() -> Result<()> {
        let guard = lock_store();
        Self::reload_locked(&guard)
    }
    /// Read the viewers again from the table, forgetting every compiled
    /// schema: the rows were written under the caches (a page's data,
    /// refreshed from the bridge).
    pub fn reload() -> Result<()> {
        let guard = lock_store();
        PROTO_POOL_CACHE.clear();
        Self::reload_locked(&guard)
    }
    pub fn list_protos_with_id() -> Vec<(String, ProtoConfig)> {
        PROTO_INDEX.list_raw()
    }
    pub fn parse_protobuf(content: &str, includes: &str) -> Result<(DescriptorPool, Vec<String>)> {
        parse_protobuf(content, includes)
    }
    pub fn get_proto(id: &str) -> Result<ProtoConfig> {
        let db = get_database()?;
        let read_txn = db.begin_read()?;
        let table = read_txn.open_table(PROTO_TABLE)?;
        let Some(v) = table.get(id)? else {
            return Err(Error::Invalid {
                message: "proto not found".to_string(),
            });
        };
        let proto: ProtoConfig = serde_json::from_slice(v.value())?;
        Ok(proto)
    }
    pub fn delete_proto(id: &str) -> Result<()> {
        let _guard = lock_store();
        let db = get_database()?;
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(PROTO_TABLE)?;
            table.remove(id)?;
        }
        write_txn.commit()?;
        PROTO_INDEX.remove(id);
        PROTO_POOL_CACHE.remove(id);
        Ok(())
    }
    pub fn match_key_to_name(server_id: &str, key: &str) -> Option<String> {
        PROTO_INDEX.match_with(server_id, key, |rule| rule.id.clone())
    }
    pub fn upsert_proto(id: &str, proto: ProtoConfig) -> Result<()> {
        if proto.name.is_empty() {
            return Err(Error::Invalid {
                message: "proto name is empty".to_string(),
            });
        }
        let _guard = lock_store();
        let db = get_database()?;
        let write_txn = db.begin_write()?;
        {
            let mut table = write_txn.open_table(PROTO_TABLE)?;
            let json_val = serde_json::to_string(&proto)?;
            table.insert(id, json_val.as_bytes())?;
        }
        write_txn.commit()?;
        PROTO_INDEX.upsert(Self::to_spec(id.to_string(), proto));
        PROTO_POOL_CACHE.remove(id);
        Ok(())
    }
    pub fn decode_data(id: &str, data: &[u8]) -> Result<String> {
        let compiled = PROTO_POOL_CACHE.get(id).map(|entry| entry.value().clone());
        if let Some((pool, target_message)) = compiled {
            return proto_to_json(&pool, &target_message, data);
        }
        let proto = {
            let db = get_database()?;
            let read_txn = db.begin_read()?;
            let table = read_txn.open_table(PROTO_TABLE)?;
            let Some(v) = table.get(id)? else {
                return Err(Error::Invalid {
                    message: "proto not found".to_string(),
                });
            };
            let proto: ProtoConfig = serde_json::from_slice(v.value())?;
            proto
        };
        let content = proto.content.unwrap_or_default();
        if content.trim().is_empty() {
            return Err(Error::Invalid {
                message: "proto content is empty".to_string(),
            });
        };
        let includes = proto.includes.unwrap_or_default();
        let (pool, messages) = parse_protobuf(&content, &includes)?;
        let mut target_message = proto.target_message.unwrap_or_default();
        if target_message.is_empty() {
            target_message = messages.first().map(|item| item.to_string()).unwrap_or_default();
        }

        if target_message.is_empty() {
            return Err(Error::Invalid {
                message: "target message is empty".to_string(),
            });
        }
        if !names_a_proto_file(&content) {
            PROTO_POOL_CACHE.insert(id.to_string(), (pool.clone(), target_message.clone()));
        }
        proto_to_json(&pool, &target_message, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::init_database_for_tests;
    use zedis_core::fs::override_config_dir;

    fn setup() {
        override_config_dir(std::env::temp_dir().join(format!("zedis-test-config-{}", std::process::id())));
        init_database_for_tests();
    }

    fn config(server_id: &str, pattern: &str, mode: MatchMode) -> ProtoConfig {
        ProtoConfig {
            server_id: server_id.to_string(),
            name: "orders".to_string(),
            match_pattern: pattern.to_string(),
            mode,
            includes: None,
            content: Some("syntax = \"proto3\";".to_string()),
            target_message: Some("Order".to_string()),
        }
    }

    fn write_raw(id: &str, json: &[u8]) {
        let db = get_database().expect("database");
        let txn = db.begin_write().expect("begin write");
        {
            let mut table = txn.open_table(PROTO_TABLE).expect("open");
            table.insert(id, json).expect("insert");
        }
        txn.commit().expect("commit");
    }

    fn raw_exists(id: &str) -> bool {
        let db = get_database().expect("database");
        let txn = db.begin_read().expect("begin read");
        let table = txn.open_table(PROTO_TABLE).expect("open");
        table.get(id).expect("get").is_some()
    }

    /// A page's schema is compiled from its text alone, in memory: the
    /// well-known types import, a value decodes by it, and a file the text
    /// imports that is not one of those is reported, not looked for.
    #[test]
    fn a_schema_compiles_from_its_text_with_the_well_known_types() {
        let schema = r#"
            syntax = "proto3";
            package shop;
            import "google/protobuf/timestamp.proto";
            message Order { string id = 1; google.protobuf.Timestamp at = 2; }
        "#;
        let (pool, messages) = compile_inline(schema).expect("compiles");
        assert!(messages.contains(&"shop.Order".to_string()), "{messages:?}");
        // id = "a1": field 1, length-delimited.
        let json = proto_to_json(&pool, "shop.Order", &[0x0a, 0x02, b'a', b'1']).expect("decodes");
        assert!(json.contains("\"a1\""), "{json}");

        let missing = compile_inline("syntax = \"proto3\"; import \"other.proto\";");
        assert!(missing.is_err());
    }

    #[test]
    fn a_proto_saved_by_an_older_build_still_loads() {
        let legacy = br#"{"server_id":"s1","name":"orders","match_pattern":"order:"}"#;
        let parsed: ProtoConfig = serde_json::from_slice(legacy).expect("legacy row parses");
        assert_eq!(parsed.match_pattern, "order:");
        assert_eq!(parsed.mode, MatchMode::Prefix);
        assert!(parsed.content.is_none());
    }

    #[test]
    fn the_schema_text_stays_on_disk_and_out_of_the_cache() {
        setup();
        ProtoManager::upsert_proto("pr-rt", config("pr-rt-srv", "order:", MatchMode::Prefix)).expect("upsert");

        // The cache is a metadata index — a .proto body can be large and is only
        // needed when something is actually decoded.
        let cached = ProtoManager::list_protos_with_id()
            .into_iter()
            .find(|(id, _)| id == "pr-rt")
            .expect("cached");
        assert!(cached.1.content.is_none());

        let stored = ProtoManager::get_proto("pr-rt").expect("get");
        assert_eq!(stored.content.as_deref(), Some("syntax = \"proto3\";"));
        assert_eq!(stored.target_message.as_deref(), Some("Order"));

        ProtoManager::delete_proto("pr-rt").expect("delete");
        assert!(ProtoManager::get_proto("pr-rt").is_err());
        assert!(!raw_exists("pr-rt"));
        assert!(ProtoManager::match_key_to_name("pr-rt-srv", "order:1").is_none());
    }

    #[test]
    fn matches_a_key_by_every_mode_and_only_for_its_own_server() {
        setup();
        ProtoManager::upsert_proto("pr-pre", config("pr-m-srv", "order:", MatchMode::Prefix)).expect("upsert");
        ProtoManager::upsert_proto("pr-suf", config("pr-m-srv", ":pb", MatchMode::Suffix)).expect("upsert");
        ProtoManager::upsert_proto("pr-exa", config("pr-m-srv", "exactly", MatchMode::Exact)).expect("upsert");
        ProtoManager::upsert_proto("pr-re", config("pr-m-srv", "^ev[0-9]+$", MatchMode::Regex)).expect("upsert");

        assert_eq!(
            ProtoManager::match_key_to_name("pr-m-srv", "order:1").as_deref(),
            Some("pr-pre")
        );
        assert_eq!(
            ProtoManager::match_key_to_name("pr-m-srv", "blob:pb").as_deref(),
            Some("pr-suf")
        );
        assert_eq!(
            ProtoManager::match_key_to_name("pr-m-srv", "exactly").as_deref(),
            Some("pr-exa")
        );
        assert_eq!(
            ProtoManager::match_key_to_name("pr-m-srv", "ev7").as_deref(),
            Some("pr-re")
        );
        assert!(ProtoManager::match_key_to_name("pr-m-srv", "nothing").is_none());
        assert!(ProtoManager::match_key_to_name("pr-other-srv", "order:1").is_none());
    }

    /// A decoded viewer's compiled schema is reused, and a save replaces it.
    #[test]
    fn a_saved_schema_replaces_the_compiled_one() {
        setup();
        let mut first = config("pr-dec-srv", "dec:", MatchMode::Prefix);
        first.content = Some("syntax = \"proto3\"; message A { int32 x = 1; }".to_string());
        first.target_message = Some("A".to_string());
        ProtoManager::upsert_proto("pr-dec", first).expect("upsert");
        // Field 1, varint 42.
        let data = [0x08, 0x2a];
        let decoded = ProtoManager::decode_data("pr-dec", &data).expect("decode");
        assert!(decoded.contains("\"x\": 42"), "{decoded}");
        assert!(
            PROTO_POOL_CACHE.contains_key("pr-dec"),
            "an inline schema is kept compiled"
        );
        assert_eq!(ProtoManager::decode_data("pr-dec", &data).expect("again"), decoded);

        let mut second = config("pr-dec-srv", "dec:", MatchMode::Prefix);
        second.content = Some("syntax = \"proto3\"; message B { int32 y = 1; }".to_string());
        second.target_message = Some("B".to_string());
        ProtoManager::upsert_proto("pr-dec", second).expect("upsert");
        let decoded = ProtoManager::decode_data("pr-dec", &data).expect("decode");
        assert!(
            decoded.contains("\"y\": 42"),
            "the new schema, not the cached one: {decoded}"
        );

        ProtoManager::delete_proto("pr-dec").expect("delete");
        assert!(!PROTO_POOL_CACHE.contains_key("pr-dec"));
        assert!(ProtoManager::decode_data("pr-dec", &data).is_err());
    }

    #[test]
    fn a_regex_that_does_not_compile_matches_nothing() {
        assert!(!MatchMode::Regex.matches("[", "["));
        assert!(!MatchMode::Regex.matches("[", "anything"));
        assert!(MatchMode::Regex.matches("^a+$", "aaa"));
        assert!(!MatchMode::Regex.matches("^a+$", "aab"));
    }

    #[test]
    fn refuses_an_unnamed_proto() {
        setup();
        let mut unnamed = config("pr-bad-srv", "k", MatchMode::Prefix);
        unnamed.name = String::new();
        assert!(ProtoManager::upsert_proto("pr-bad", unnamed).is_err());
        assert!(!raw_exists("pr-bad"));
    }

    #[test]
    fn one_unreadable_row_no_longer_hides_every_row_after_it() {
        setup();
        // `init` used to propagate the first parse error, so whichever entries
        // sorted after the bad one silently disappeared from the picker. The
        // ids here bracket the broken one in key order on purpose.
        write_raw("pr-init-1-broken", b"} not json {");
        ProtoManager::upsert_proto("pr-init-2-good", config("pr-init-srv", "after:", MatchMode::Prefix))
            .expect("upsert");
        PROTO_INDEX.remove("pr-init-2-good");

        ProtoManager::init().expect("init");

        assert!(PROTO_INDEX.contains_id("pr-init-2-good"), "later rows still load");
        assert!(!PROTO_INDEX.contains_id("pr-init-1-broken"));
        assert!(raw_exists("pr-init-1-broken"), "an unreadable row is never deleted");
    }

    #[test]
    fn deterministic_specificity_precedence_and_reload_stay_synced() {
        setup();
        let entries = [
            ("pr-tie-re", "^user:.*", MatchMode::Regex),
            ("pr-tie-short", "user:", MatchMode::Prefix),
            ("pr-tie-long", "user:profile:", MatchMode::Prefix),
            ("pr-tie-z", ":item", MatchMode::Suffix),
            ("pr-tie-a", "item:", MatchMode::Prefix),
            ("pr-tie-exact", "user:admin", MatchMode::Exact),
        ];
        // Insert in reverse order (Exact last, Regex first) and verify specificity wins.
        for (id, pattern, mode) in &entries {
            ProtoManager::upsert_proto(id, config("pr-spec-srv", pattern, mode.clone())).expect("upsert");
        }
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "user:admin").as_deref(),
            Some("pr-tie-exact")
        );
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "user:profile:9").as_deref(),
            Some("pr-tie-long")
        );
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "user:guest").as_deref(),
            Some("pr-tie-short")
        );
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "item::item").as_deref(),
            Some("pr-tie-a")
        );
        // Re-insert in reverse order and confirm identical results.
        for (id, _, _) in &entries {
            ProtoManager::delete_proto(id).expect("delete");
        }
        for (id, pattern, mode) in entries.iter().rev() {
            ProtoManager::upsert_proto(id, config("pr-spec-srv", pattern, mode.clone())).expect("upsert rev");
        }
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "user:admin").as_deref(),
            Some("pr-tie-exact")
        );
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "user:profile:9").as_deref(),
            Some("pr-tie-long")
        );
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "user:guest").as_deref(),
            Some("pr-tie-short")
        );

        // Upserting onto a new server_id removes the rule from the old server.
        ProtoManager::upsert_proto("pr-tie-exact", config("pr-spec-other", "user:admin", MatchMode::Exact))
            .expect("move server");
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-other", "user:admin").as_deref(),
            Some("pr-tie-exact")
        );
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "user:admin").as_deref(),
            Some("pr-tie-short")
        );

        // Reload keeps index in sync with DB.
        ProtoManager::reload().expect("reload");
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "user:profile:9").as_deref(),
            Some("pr-tie-long")
        );

        // Deleting higher-precedence prefix rules falls back to regex.
        ProtoManager::delete_proto("pr-tie-short").expect("delete short");
        assert_eq!(
            ProtoManager::match_key_to_name("pr-spec-srv", "user:guest").as_deref(),
            Some("pr-tie-re")
        );

        for (id, _, _) in &entries {
            let _ = ProtoManager::delete_proto(id);
        }
        assert!(ProtoManager::match_key_to_name("pr-spec-srv", "user:profile:9").is_none());
    }
}
