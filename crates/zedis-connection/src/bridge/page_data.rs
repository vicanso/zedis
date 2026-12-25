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

//! Page-owned rows, shared key notes, and scripts synced with the bridge (ADR 17).

use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

/// One of an account's own rows of the page's data (ADR 17): a list of key
/// names under a server and database, or the preferences file.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgePageRow {
    /// `favorites`, `recent_keys`, `search_history` or `preferences`.
    pub table: String,
    pub key: String,
    pub value: String,
}

/// A key's tag and note on one server, and who left them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BridgeKeyNote {
    #[serde(rename = "server", alias = "server_id")]
    pub server_id: String,
    pub key: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub at: u64,
}

/// A saved Lua script: the page's own JSON for it, and whether it is shared.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BridgeScript {
    pub id: String,
    pub json: String,
    pub shared: bool,
}

/// What the page keeps on the bridge, as it is when the page starts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BridgePageSeed {
    /// Who is signed in.
    pub account: String,
    /// Whether that account may change nothing anybody else sees — the
    /// script library's saves, a key's tag and note.
    pub read_only: bool,
    /// Whether the bridge keeps the account's own rows. Not a locked
    /// account's: its favorites, history and preferences stay in the page.
    pub rows_kept: bool,
    pub rows: Vec<BridgePageRow>,
    pub key_notes: Vec<BridgeKeyNote>,
    pub scripts: Vec<BridgeScript>,
}

/// The page's own data, sent to the bridge as it changes (ADR 17): what the
/// browser used to keep in the tab until a reload emptied it.
pub trait BridgePageData: Send + Sync + 'static {
    /// One of the account's rows, or `None` to forget it.
    fn put_row(&self, table: String, key: String, value: Option<String>);
    /// A key's tag and note on a server; neither forgets them.
    fn put_key_note(&self, server_id: String, key: String, tag: Option<String>, note: String);
    fn put_script(&self, script: BridgeScript);
    fn delete_script(&self, id: String);
    /// Whether a change made here has not reached the bridge yet.
    fn writes_pending(&self) -> bool;
    /// Read what other accounts changed now rather than at the next round.
    fn refresh_soon(&self);
}

static PAGE_DATA: OnceLock<Arc<dyn BridgePageData>> = OnceLock::new();

/// Install where the page's data goes. The first call wins.
pub fn set_bridge_page_data(page_data: Arc<dyn BridgePageData>) {
    if PAGE_DATA.set(page_data).is_err() {
        tracing::warn!("the bridge page data was already installed; keeping the first");
    }
}

/// Where the page's data goes, or `None` — on the desktop, always.
pub fn bridge_page_data() -> Option<Arc<dyn BridgePageData>> {
    PAGE_DATA.get().cloned()
}
