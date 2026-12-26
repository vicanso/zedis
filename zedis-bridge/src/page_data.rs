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

//! The page's own data (ADR 17, step 4): favorites/preferences rows, key tags
//! and notes, and saved Lua scripts.
//!
//! [`PageData`] centralizes validation, size limits, locked-account enforcement,
//! and script visibility rules above any [`PageDataBackend`]; HTTP routes stay
//! thin extraction/response adapters.

mod local;
#[cfg(test)]
mod tests;

pub use local::{LocalKeyNotes, LocalPageData, LocalPageRows, LocalScripts};

use crate::api::{
    ApiError, ApiResult, AppState, authorize, authorize_write, refuse_read_only_on, visible_server, visible_to,
};
use crate::audit::{Event, Origin};
use crate::auth::now_secs;
use crate::static_files::{etag_of, matches_etag};
use crate::store::PageDataBackend;
use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, put},
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::path::Path as FsPath;
use std::sync::Arc;
use zedis_connection::bridge_wire::{
    PageDataWire, PageScriptWire, PutKeyNoteWireRequest, PutPageRowWireRequest, PutScriptWireRequest,
};
use zedis_connection::{BridgeKeyNote, BridgePageRow, get_servers};

/// The tables an account keeps rows in, as the page names them.
pub const ROW_TABLES: [&str; 7] = [
    "favorites",
    "recent_keys",
    "search_history",
    "preferences",
    "protos",
    "alert_rules",
    "view_as_rules",
];
/// One row: a list of key names, the preferences file, a proto viewer.
pub const MAX_ROW_BYTES: usize = 256 * 1024;
/// Everything one account keeps, so a page in a loop cannot fill the disk.
pub const MAX_ACCOUNT_BYTES: usize = 4 * 1024 * 1024;
/// What a row is filed under: a server and database, or a file name.
pub const MAX_ROW_KEY_BYTES: usize = 512;
/// A Redis key name, as a note is filed under it.
pub const MAX_KEY_BYTES: usize = 4096;
pub const MAX_NOTE_CHARS: usize = 4096;
pub const MAX_SCRIPT_BYTES: usize = 256 * 1024;

/// One account's rows: table -> key -> value.
pub type AccountRows = BTreeMap<String, BTreeMap<String, String>>;

/// Why a row write was rejected at the backend seam.
#[derive(Debug)]
pub enum RowError {
    TooLarge,
    Store(io::Error),
}

impl From<io::Error> for RowError {
    fn from(e: io::Error) -> Self {
        Self::Store(e)
    }
}

/// Domain errors enforced by [`PageData`].
#[derive(Debug)]
pub enum PageDataError {
    Forbidden(String),
    BadRequest(String),
    NotFound(String),
    Store(io::Error),
}

impl From<io::Error> for PageDataError {
    fn from(e: io::Error) -> Self {
        Self::Store(e)
    }
}

impl From<PageDataError> for ApiError {
    fn from(e: PageDataError) -> Self {
        match e {
            PageDataError::Forbidden(msg) => ApiError::Forbidden(msg),
            PageDataError::BadRequest(msg) => ApiError::BadRequest(msg),
            PageDataError::NotFound(msg) => ApiError::NotFound(msg),
            PageDataError::Store(err) => store_error(err),
        }
    }
}

/// A key's tag and note on one server, and who left them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyNote {
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub note: String,
    pub by: String,
    pub at: u64,
}

/// A saved Lua script, as the page stores it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScriptRecord {
    pub id: String,
    /// The account it belongs to; `None` is shared.
    #[serde(default)]
    pub owner: Option<String>,
    pub script: Box<RawValue>,
    pub updated_by: String,
    pub updated_at: u64,
}

impl ScriptRecord {
    /// The script's name, for the audit log.
    pub(crate) fn name(&self) -> String {
        #[derive(Deserialize)]
        struct Named {
            #[serde(default)]
            name: String,
        }
        serde_json::from_str::<Named>(self.script.get())
            .map(|named| named.name)
            .unwrap_or_default()
    }

    pub(crate) fn visible_to(&self, account: &str) -> bool {
        self.owner.as_deref().is_none_or(|owner| owner == account)
    }
}

/// Summary returned after saving a script.
pub(crate) struct SavedScript {
    pub id: String,
    pub name: String,
    pub shared: bool,
    pub created: bool,
}

/// Summary returned after deleting a script.
pub(crate) struct DeletedScript {
    pub id: String,
    pub name: String,
}

/// Deep module enforcing validation, quotas, and ownership invariants for
/// browser page data across Local, SQL, and Redis backends.
#[derive(Clone)]
pub struct PageData {
    backend: Arc<dyn PageDataBackend>,
}

impl PageData {
    pub fn new(backend: Arc<dyn PageDataBackend>) -> Self {
        Self { backend }
    }

    pub fn local(dir: &FsPath) -> Self {
        Self::new(Arc::new(LocalPageData::from_data_dir(dir)))
    }

    /// Reads an account's rows; returns empty when `locked` so demonstration
    /// accounts keep no personal state on the bridge.
    pub async fn rows_for(&self, account: &str, locked: bool) -> io::Result<AccountRows> {
        if locked {
            return Ok(AccountRows::new());
        }
        self.backend.rows(account.to_string()).await
    }

    /// Validates and persists (or deletes) one row for `account`.
    pub async fn put_validated_row(
        &self,
        account: &str,
        locked: bool,
        table: String,
        key: String,
        value: Option<String>,
    ) -> Result<(), PageDataError> {
        if locked {
            return Err(PageDataError::Forbidden(
                "this account is locked: the bridge keeps no rows of its own for it".to_string(),
            ));
        }
        if !ROW_TABLES.contains(&table.as_str()) {
            return Err(PageDataError::BadRequest(format!("no table {table:?}")));
        }
        if key.is_empty() || key.len() > MAX_ROW_KEY_BYTES {
            return Err(PageDataError::BadRequest("a row's key is 1 to 512 bytes".to_string()));
        }
        if value.as_ref().is_some_and(|v| v.len() > MAX_ROW_BYTES) {
            return Err(PageDataError::BadRequest("the row is too large to keep".to_string()));
        }
        match self.backend.put_row(account.to_string(), table, key, value).await {
            Ok(()) => Ok(()),
            Err(RowError::TooLarge) => Err(PageDataError::BadRequest(
                "this account keeps too much already".to_string(),
            )),
            Err(RowError::Store(e)) => Err(PageDataError::Store(e)),
        }
    }

    pub async fn put_row_raw(
        &self,
        account: String,
        table: String,
        key: String,
        value: Option<String>,
    ) -> Result<(), RowError> {
        self.backend.put_row(account, table, key, value).await
    }

    pub async fn forget_account(&self, account: &str) -> io::Result<()> {
        self.backend.forget_rows(account.to_string()).await
    }

    pub async fn list_notes(&self, server_id: &str) -> io::Result<BTreeMap<String, KeyNote>> {
        self.backend.list_notes(server_id.to_string()).await
    }

    /// Validates tag format and note length before writing or deleting `key`'s note.
    pub async fn put_validated_note(
        &self,
        server_id: &str,
        by: &str,
        key: String,
        tag: Option<String>,
        note: String,
    ) -> Result<(), PageDataError> {
        if key.is_empty() || key.len() > MAX_KEY_BYTES {
            return Err(PageDataError::BadRequest("a key is 1 to 4096 bytes".to_string()));
        }
        if note.chars().count() > MAX_NOTE_CHARS {
            return Err(PageDataError::BadRequest(
                "a note is at most 4096 characters".to_string(),
            ));
        }
        let tag = tag.filter(|t| !t.trim().is_empty());
        if tag
            .as_deref()
            .is_some_and(|t| t.len() > 32 || !t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            return Err(PageDataError::BadRequest("a tag is a colour's name".to_string()));
        }
        let entry = (tag.is_some() || !note.trim().is_empty()).then(|| KeyNote {
            tag,
            note,
            by: by.to_string(),
            at: now_secs(),
        });
        self.backend.put_note(server_id.to_string(), key, entry).await?;
        Ok(())
    }

    pub async fn put_note_raw(&self, server_id: String, key: String, note: Option<KeyNote>) -> io::Result<()> {
        self.backend.put_note(server_id, key, note).await
    }

    pub async fn remove_server_notes(&self, server_id: &str) -> io::Result<()> {
        self.backend.remove_server_notes(server_id.to_string()).await
    }

    pub async fn list_scripts(&self) -> io::Result<Vec<ScriptRecord>> {
        self.backend.list_scripts().await
    }

    pub async fn list_visible_scripts(&self, account: &str) -> io::Result<Vec<ScriptRecord>> {
        Ok(self
            .backend
            .list_scripts()
            .await?
            .into_iter()
            .filter(|s| s.visible_to(account))
            .collect())
    }

    /// Validates ID, byte cap, and visibility before saving a script.
    pub(crate) async fn save_script(
        &self,
        account: &str,
        id: String,
        shared: bool,
        script: Box<RawValue>,
    ) -> Result<SavedScript, PageDataError> {
        if id.is_empty() || id.len() > 128 {
            return Err(PageDataError::BadRequest("a script's id is 1 to 128 bytes".to_string()));
        }
        if script.get().len() > MAX_SCRIPT_BYTES {
            return Err(PageDataError::BadRequest("the script is too large to keep".to_string()));
        }
        let stored = self.backend.list_scripts().await?.into_iter().find(|s| s.id == id);
        if stored.as_ref().is_some_and(|s| !s.visible_to(account)) {
            return Err(PageDataError::NotFound(format!("no script {id}")));
        }
        let record = ScriptRecord {
            id: id.clone(),
            owner: (!shared).then(|| account.to_string()),
            script,
            updated_by: account.to_string(),
            updated_at: now_secs(),
        };
        let name = record.name();
        self.backend.put_script(record).await?;
        Ok(SavedScript {
            id,
            name,
            shared,
            created: stored.is_none(),
        })
    }

    /// Checks script visibility and deletes it if visible to `account`.
    pub(crate) async fn delete_visible_script(
        &self,
        account: &str,
        id: &str,
    ) -> Result<Option<DeletedScript>, PageDataError> {
        let visible = self
            .backend
            .list_scripts()
            .await?
            .into_iter()
            .any(|s| s.id == id && s.visible_to(account));
        if !visible {
            return Err(PageDataError::NotFound(format!("no script {id}")));
        }
        Ok(self.backend.remove_script(id.to_string()).await?.map(|removed| {
            let name = removed.name();
            DeletedScript { id: removed.id, name }
        }))
    }

    pub async fn put_script_raw(&self, record: ScriptRecord) -> io::Result<()> {
        self.backend.put_script(record).await
    }

    pub async fn remove_script_raw(&self, id: &str) -> io::Result<Option<ScriptRecord>> {
        self.backend.remove_script(id.to_string()).await
    }
}

// ---- routes -----------------------------------------------------------------

pub(crate) fn routes(router: Router<AppState>, at: &impl Fn(&str) -> String) -> Router<AppState> {
    router
        .route(&at("/v1/page-data"), get(page_data))
        .route(&at("/v1/page-data/rows"), put(put_row))
        .route(&at("/v1/servers/{id}/key-notes"), put(put_key_note))
        .route(&at("/v1/scripts/{id}"), put(put_script).delete(delete_script))
}

fn store_error(e: io::Error) -> ApiError {
    tracing::error!(error = %e, "the page's data could not be kept");
    ApiError::Upstream(format!("the bridge could not keep it: {e}"))
}

type PageScript = PageScriptWire<Box<RawValue>>;
type PageDataPayload = PageDataWire<Box<RawValue>>;

async fn page_data(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let data = gather(&state, &headers, peer).await?;
    let body = serde_json::to_vec(&data).map_err(|e| ApiError::Upstream(e.to_string()))?;
    let etag = etag_of(&body);
    let unchanged = headers
        .get("if-none-match")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|tags| matches_etag(Some(tags), &etag));
    let response = Response::builder()
        .header("etag", &etag)
        .header("cache-control", "no-cache");
    let response = if unchanged {
        response.status(StatusCode::NOT_MODIFIED).body(Body::empty())
    } else {
        response
            .header("content-type", "application/json")
            .body(Body::from(body))
    };
    response.map_err(|e| ApiError::Upstream(e.to_string()))
}

async fn gather(state: &AppState, headers: &HeaderMap, peer: SocketAddr) -> ApiResult<PageDataPayload> {
    let account = authorize(state, headers, &mut Origin::new(peer, headers)).await?;
    let locked = state.accounts.is_locked(&account);
    let rows = state.page_data.rows_for(&account, locked).await.map_err(store_error)?;
    let rows = rows
        .into_iter()
        .flat_map(|(table, rows)| {
            rows.into_iter().map(move |(key, value)| BridgePageRow {
                table: table.clone(),
                key,
                value,
            })
        })
        .collect();
    let mut key_notes = Vec::new();
    for server in get_servers().unwrap_or_default() {
        if !visible_to(&state.accounts, &server, &account) {
            continue;
        }
        let notes = state.page_data.list_notes(&server.id).await.map_err(store_error)?;
        key_notes.extend(notes.into_iter().map(|(key, note)| BridgeKeyNote {
            server_id: server.id.clone(),
            key,
            tag: note.tag,
            note: note.note,
            by: note.by,
            at: note.at,
        }));
    }
    let scripts = state
        .page_data
        .list_visible_scripts(&account)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|script| PageScript {
            id: script.id,
            shared: script.owner.is_none(),
            owner: script.owner,
            updated_by: script.updated_by,
            updated_at: script.updated_at,
            script: script.script,
        })
        .collect();
    Ok(PageDataPayload {
        read_only: state.accounts.is_read_only(&account),
        rows_kept: !locked,
        account,
        rows,
        key_notes,
        scripts,
    })
}

async fn put_row(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<PutPageRowWireRequest>,
) -> ApiResult<StatusCode> {
    let account = authorize(&state, &headers, &mut Origin::new(peer, &headers)).await?;
    let locked = state.accounts.is_locked(&account);
    state
        .page_data
        .put_validated_row(&account, locked, req.table, req.key, req.value)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn put_key_note(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<PutKeyNoteWireRequest>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    refuse_read_only_on(&state, &account, &server, &origin, "key_note")?;
    state
        .page_data
        .put_validated_note(&server.id, &account, req.key, req.tag, req.note)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn put_script(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<PutScriptWireRequest<Box<RawValue>>>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize_write(&state, &headers, &mut origin, "script_save").await?;
    let saved = state
        .page_data
        .save_script(&account, id, req.shared, req.script)
        .await?;
    state.audit.record(
        &account,
        &origin,
        Event::ScriptSaved {
            id: saved.id,
            name: saved.name,
            shared: saved.shared,
            created: saved.created,
        },
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_script(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize_write(&state, &headers, &mut origin, "script_delete").await?;
    if let Some(deleted) = state.page_data.delete_visible_script(&account, &id).await? {
        state.audit.record(
            &account,
            &origin,
            Event::ScriptDeleted {
                id: deleted.id,
                name: deleted.name,
            },
        );
    }
    Ok(StatusCode::NO_CONTENT)
}
