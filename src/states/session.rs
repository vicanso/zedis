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

use crate::error::Error;
#[cfg(target_family = "wasm")]
use crate::helpers::browser_store_path;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::get_or_create_config_dir;
use crate::helpers::{LoadedConfig, load_config_with_recovery, write_file_atomic};
#[cfg(target_family = "wasm")]
use crate::states::page_account;
use arc_swap::ArcSwap;
use gpui::{Action, App, AppContext};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::{fmt, str};
#[cfg(not(target_family = "wasm"))]
use tracing::debug;
use tracing::error;

type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(not(target_family = "wasm"))]
fn session_config_path() -> Result<PathBuf> {
    let config_dir = get_or_create_config_dir()?;
    let path = config_dir.join("redis-sessions.toml");
    debug!(file = path.display().to_string(), "get or create server config");
    if path.exists() {
        return Ok(path);
    }
    std::fs::write(&path, "")?;
    Ok(path)
}

#[cfg(target_family = "wasm")]
fn session_config_path() -> Result<PathBuf> {
    Ok(match page_account().filter(|a| !a.is_empty()) {
        Some(account) => browser_store_path(&format!("redis-sessions/{account}.toml")),
        None => browser_store_path("redis-sessions.toml"),
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema, Action)]
pub enum QueryMode {
    #[default]
    All,
    Prefix,
    Exact,
}

impl fmt::Display for QueryMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            QueryMode::Prefix => "^",
            QueryMode::Exact => "=",
            _ => "*",
        };
        write!(f, "{}", s)
    }
}

impl FromStr for QueryMode {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "^" => Ok(QueryMode::Prefix),
            "=" => Ok(QueryMode::Exact),
            _ => Ok(QueryMode::All),
        }
    }
}

/// Key-tree filter by key type, dispatched from the key-tree menu.
/// `All` clears the filter; the others map to `KeyType` in the handler.
/// Native types also narrow server-side via `SCAN … TYPE`; the module
/// types (JSON / TimeSeries / Vector Set / Probabilistic) have no SCAN
/// filter, so they rely purely on the client-side post-filter over the
/// types `fill_key_types` resolves. One `Probabilistic` entry covers all
/// five sketch kinds (BF / CF / CMS / TOPK / TDIGEST).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema, Action)]
pub enum KeyTypeFilter {
    #[default]
    All,
    String,
    List,
    Set,
    Zset,
    Hash,
    Stream,
    Array,
    Json,
    TimeSeries,
    Vectorset,
    Probabilistic,
    /// A module type by its interned id (`ModuleTypeId::raw`) — the
    /// menu lists whichever module types the loaded keys have.
    Module(u16),
}

#[derive(Debug, Default, Deserialize, Clone, Serialize)]
pub struct SessionOption {
    pub id: String,
    pub soft_wrap: Option<bool>,
    pub query_mode: Option<String>,
    pub refresh_interval_sec: Option<u32>,
    /// Unix seconds of the last successful connect. A cache, not user data —
    /// it lives here rather than in `redis-servers.toml` so exporting or
    /// syncing a server list never carries one machine's usage with it.
    pub last_connected_at: Option<i64>,
}

#[derive(Debug, Default, Deserialize, Clone, Serialize)]
struct SessionOptions {
    options: Vec<SessionOption>,
}

static SESSION_OPTION_MAP: LazyLock<ArcSwap<HashMap<String, SessionOption>>> =
    LazyLock::new(|| ArcSwap::from_pointee(HashMap::new()));

static SESSION_LOADED: AtomicBool = AtomicBool::new(false);

/// Held while `redis-sessions.toml` is written, so saves reach the file in turn.
static SESSION_FILE_WRITE: Mutex<()> = Mutex::new(());

fn get_session_options() -> Result<Arc<HashMap<String, SessionOption>>> {
    if !SESSION_LOADED.load(Ordering::Acquire) {
        let path = session_config_path()?;
        let LoadedConfig { value, .. } = load_config_with_recovery(&path, |text| {
            toml::from_str::<SessionOptions>(text).map_err(|e| e.to_string())
        })?;
        let mut configs = HashMap::new();
        if let Some(data) = value {
            for option in data.options {
                configs.insert(option.id.clone(), option);
            }
        }
        SESSION_OPTION_MAP.store(Arc::new(configs));
        SESSION_LOADED.store(true, Ordering::Release);
    }
    Ok(SESSION_OPTION_MAP.load().clone())
}

pub fn get_session_option(id: &str) -> Result<SessionOption> {
    let options = get_session_options()?;
    Ok(options.get(id).cloned().unwrap_or_else(|| SessionOption {
        id: id.to_string(),
        ..Default::default()
    }))
}

pub fn save_session_option(id: &str, mut option: SessionOption, cx: &App) {
    if id.is_empty() {
        return;
    }
    let id = id.to_string();
    option.id = id.clone();
    cx.spawn(async move |cx| {
        let task = cx.background_spawn(async move {
            // Loaded from disk / localStorage first, if it has not been yet.
            get_session_options()?;
            SESSION_OPTION_MAP.rcu(|current| {
                let mut next = HashMap::clone(current);
                next.insert(id.clone(), option.clone());
                next
            });
            let _turn = SESSION_FILE_WRITE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let options: Vec<SessionOption> = SESSION_OPTION_MAP.load().values().cloned().collect();
            let path = session_config_path()?;
            let value = toml::to_string(&SessionOptions { options })?;
            write_file_atomic(&path, value.as_bytes())?;
            Ok(())
        });
        let result: Result<()> = task.await;
        if let Err(e) = &result {
            error!(error = %e, "Failed to save session option");
        }
    })
    .detach();
}
