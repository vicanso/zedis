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

//! What becomes of the server entries and Lua scripts an account kept to
//! itself when the account goes (ADR 17): handed to another account, shared
//! with every account, or deleted with it — the administrator's choice, made
//! in the deletion, so nothing is left behind that nobody can see.
//!
//! Sharing is never the default. A private entry carries its owner's Redis
//! password, and sharing it lets every account use that connection — a
//! choice to make on purpose. The default is the administrator who deletes.
//!
//! An owner that is no account any more — deleted before this existed — is
//! an orphan, and is settled the same way.

use crate::api::{ApiError, ApiResult, AppState};
use crate::audit::{Change, Event, Handover, Origin, ServerRef};
use std::collections::{BTreeMap, BTreeSet};
pub(crate) use zedis_connection::{
    BridgeDisposition as Disposition, BridgeOwned as Owned, BridgeOwnedItem as OwnedItem,
};

fn disposition_action(disposition: &Disposition) -> &'static str {
    match disposition {
        Disposition::HandTo(_) => "handed_to",
        Disposition::Share => "shared",
        Disposition::Delete => "deleted",
    }
}

/// The owner what is kept passes to: an account, or nobody (shared).
fn disposition_new_owner(disposition: &Disposition) -> Option<String> {
    match disposition {
        Disposition::HandTo(account) => Some(account.clone()),
        Disposition::Share | Disposition::Delete => None,
    }
}

/// The audit's account of where it went.
pub(crate) fn handover_audit(owned: &Owned, disposition: &Disposition) -> Handover {
    Handover {
        action: disposition_action(disposition),
        to: disposition_new_owner(disposition),
        servers: owned.servers.len(),
        scripts: owned.scripts.len(),
    }
}

fn store_error(e: std::io::Error) -> ApiError {
    tracing::error!(error = %e, "a handover could not be kept");
    ApiError::Upstream(format!("the bridge could not keep it: {e}"))
}

/// Everything kept to itself, by owner.
async fn owned_by_owner(state: &AppState) -> ApiResult<BTreeMap<String, Owned>> {
    let mut owners: BTreeMap<String, Owned> = BTreeMap::new();
    for server in state.servers.list().await.map_err(store_error)? {
        if let Some(owner) = server.owner.filter(|owner| !owner.is_empty()) {
            owners.entry(owner).or_default().servers.push(OwnedItem {
                id: server.id,
                name: server.name,
            });
        }
    }
    for script in state.page_data.list_scripts().await.map_err(store_error)? {
        if let Some(owner) = script.owner.clone() {
            let name = script.name();
            owners
                .entry(owner)
                .or_default()
                .scripts
                .push(OwnedItem { id: script.id, name });
        }
    }
    Ok(owners)
}

/// What `owner` keeps to itself.
pub(crate) async fn owned_by(state: &AppState, owner: &str) -> ApiResult<Owned> {
    Ok(owned_by_owner(state).await?.remove(owner).unwrap_or_default())
}

/// Every owner that is no account any more, and what it left.
pub(crate) async fn orphans(state: &AppState) -> ApiResult<BTreeMap<String, Owned>> {
    let mut owners = owned_by_owner(state).await?;
    let accounts: BTreeSet<String> = owners
        .keys()
        .filter(|owner| state.accounts.exists(owner))
        .cloned()
        .collect();
    owners.retain(|owner, _| !accounts.contains(owner));
    Ok(owners)
}

/// Settle what `owner` kept to itself as `disposition` says, each change an
/// audit line under `admin` — the entries' as `server_updated` (the owner
/// from -> to) or `server_deleted`, the scripts' as `script_saved` or
/// `script_deleted`. Answers what there was.
pub(crate) async fn settle(
    state: &AppState,
    admin: &str,
    origin: &Origin,
    owner: &str,
    disposition: &Disposition,
) -> ApiResult<Owned> {
    if let Disposition::HandTo(account) = disposition {
        if account == owner {
            return Err(ApiError::BadRequest("hand it to another account".to_string()));
        }
        if !state.accounts.exists(account) {
            return Err(ApiError::BadRequest(format!("no account {account:?}")));
        }
        // A read-only account could not edit what it was given, nor a
        // disabled one sign in to see it.
        if state.accounts.is_read_only(account) {
            return Err(ApiError::BadRequest(format!(
                "{account} is read-only or disabled and cannot own entries"
            )));
        }
    }
    settle_assets(state, admin, origin, owner, disposition).await
}

/// Outcome of [`delete_account_and_settle`] after account deletion commits.
pub(crate) struct DeleteAccountOutcome {
    pub settled: Owned,
    pub settle_error: Option<ApiError>,
}

/// Commits account deletion (including `LastAdmin` and recipient checks inside
/// the CAS transaction) *before* settling private entries, scripts, and
/// personal rows so a refused deletion touches zero private assets.
///
/// Once the account removal commits, private `page_rows` are always forgotten
/// before propagating any error from asset settlement.
pub(crate) async fn delete_account_and_settle(
    state: &AppState,
    admin: &str,
    origin: &Origin,
    name: &str,
    disposition: &Disposition,
) -> ApiResult<DeleteAccountOutcome> {
    let hand_to = match disposition {
        Disposition::HandTo(to) => Some(to.as_str()),
        Disposition::Share | Disposition::Delete => None,
    };
    state.accounts.delete_with_handover(name, hand_to).await?;
    if let Err(e) = state.page_data.forget_account(name).await {
        tracing::error!(error = %e, account = name, "the deleted account's own rows could not be removed");
    }
    let mut settled = Owned::default();
    let settle_error = settle_assets_into(state, admin, origin, name, disposition, &mut settled)
        .await
        .err();
    Ok(DeleteAccountOutcome { settled, settle_error })
}

async fn settle_assets(
    state: &AppState,
    admin: &str,
    origin: &Origin,
    owner: &str,
    disposition: &Disposition,
) -> ApiResult<Owned> {
    let mut settled = Owned::default();
    settle_assets_into(state, admin, origin, owner, disposition, &mut settled).await?;
    Ok(settled)
}

async fn settle_assets_into(
    state: &AppState,
    admin: &str,
    origin: &Origin,
    owner: &str,
    disposition: &Disposition,
    settled: &mut Owned,
) -> ApiResult<()> {
    let new_owner = disposition_new_owner(disposition);

    for server in state
        .servers
        .list()
        .await
        .map_err(store_error)?
        .into_iter()
        .filter(|server| server.owner.as_deref() == Some(owner))
    {
        let item = OwnedItem {
            id: server.id.clone(),
            name: server.name.clone(),
        };
        let reference = ServerRef::from(&server);
        if *disposition == Disposition::Delete {
            if state.servers.swap(server.clone(), None).await.map_err(store_error)? {
                state.purge_server_dependents(&server).await;
                state
                    .audit
                    .record(admin, origin, Event::ServerDeleted { server: reference });
                settled.servers.push(item);
            }
            continue;
        }
        let mut handed = server.clone();
        handed.owner = new_owner.clone();
        if !state
            .servers
            .swap(server.clone(), Some(handed))
            .await
            .map_err(store_error)?
        {
            return Err(ApiError::Conflict(format!(
                "{} changed while it was being handed over; try again",
                server.name
            )));
        }
        zedis_connection::get_connection_manager().remove_server(&server);
        state.sessions.close_server(&server.id).await;
        state.watches.close_server(&server.id);
        let to = new_owner.clone().map_or(serde_json::Value::Null, Into::into);
        state.audit.record(
            admin,
            origin,
            Event::ServerUpdated {
                server: reference,
                changed: BTreeMap::from([("owner".to_string(), Change { from: owner.into(), to })]),
                secrets_changed: Vec::new(),
                shared: (*disposition == Disposition::Share).then(|| Change {
                    from: false.into(),
                    to: true.into(),
                }),
                error: None,
            },
        );
        settled.servers.push(item);
    }

    for mut script in state
        .page_data
        .list_scripts()
        .await
        .map_err(store_error)?
        .into_iter()
        .filter(|script| script.owner.as_deref() == Some(owner))
    {
        let (id, name) = (script.id.clone(), script.name());
        let item = OwnedItem {
            id: id.clone(),
            name: name.clone(),
        };
        if *disposition == Disposition::Delete {
            if state
                .page_data
                .remove_script_raw(&id)
                .await
                .map_err(store_error)?
                .is_some()
            {
                state.audit.record(admin, origin, Event::ScriptDeleted { id, name });
                settled.scripts.push(item);
            }
            continue;
        }
        script.owner = new_owner.clone();
        state.page_data.put_script_raw(script).await.map_err(store_error)?;
        state.audit.record(
            admin,
            origin,
            Event::ScriptSaved {
                id,
                name,
                shared: new_owner.is_none(),
                created: false,
            },
        );
        settled.scripts.push(item);
    }
    Ok(())
}
