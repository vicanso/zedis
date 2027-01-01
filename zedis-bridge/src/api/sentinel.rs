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

//! `/v1/servers/{id}/sentinel/…`: Sentinel topology reads and administration.
//!
//! The pooled client of a Sentinel entry talks to the data master, where
//! `SENTINEL` is unknown. These routes dial the entry's Sentinel seeds and
//! discovered peers directly through `zedis_connection::sentinel::*`.
//!
//! Reads (`info`, `masters`, `replicas`, `sentinels`, `ckquorum`) are
//! observation and open to read-only accounts that can see the entry.
//! Administration commands (`failover`, `monitor`, `set`, `remove`, `reset`,
//! `flushconfig`) require write permission on the entry (`refuse_read_only_on`),
//! enforce the entry's Prod / write-lock window or confirmation answer
//! (ADR 14, matching `MONITOR`), and emit redacted audit log lines.

use super::*;
use zedis_connection::bridge_wire::{
    SentinelConfirmWireRequest, SentinelFailoverWireResponse, SentinelInfoWireResponse, SentinelMasterWireRequest,
    SentinelMastersWireResponse, SentinelMonitorWireRequest, SentinelPeersWireResponse, SentinelReplicasWireResponse,
    SentinelRepliesWireResponse, SentinelReplyWire, SentinelResetWireRequest, SentinelSetWireRequest,
};
use zedis_connection::{
    ConfirmStrictness, DangerKind, SENTINEL_SET_OPTIONS, SentinelReply, confirm_strictness,
    error::Error as ConnectionError, redact_secrets, sentinel_ckquorum, sentinel_failover, sentinel_flushconfig,
    sentinel_masters, sentinel_monitor, sentinel_remove, sentinel_replicas, sentinel_reset, sentinel_sentinels,
    sentinel_set, summarize_replies,
};

#[cfg(test)]
mod tests;

const MAX_AUDIT_ARG_CHARS: usize = 128;

pub(super) fn routes(router: Router<AppState>, at: &impl Fn(&str) -> String) -> Router<AppState> {
    router
        .route(&at("/v1/servers/{id}/sentinel/info"), get(sentinel_info_route))
        .route(&at("/v1/servers/{id}/sentinel/masters"), get(sentinel_masters_route))
        .route(&at("/v1/servers/{id}/sentinel/replicas"), post(sentinel_replicas_route))
        .route(
            &at("/v1/servers/{id}/sentinel/sentinels"),
            post(sentinel_sentinels_route),
        )
        .route(&at("/v1/servers/{id}/sentinel/ckquorum"), post(sentinel_ckquorum_route))
        .route(&at("/v1/servers/{id}/sentinel/failover"), post(sentinel_failover_route))
        .route(&at("/v1/servers/{id}/sentinel/monitor"), post(sentinel_monitor_route))
        .route(&at("/v1/servers/{id}/sentinel/set"), post(sentinel_set_route))
        .route(&at("/v1/servers/{id}/sentinel/remove"), post(sentinel_remove_route))
        .route(&at("/v1/servers/{id}/sentinel/reset"), post(sentinel_reset_route))
        .route(
            &at("/v1/servers/{id}/sentinel/flushconfig"),
            post(sentinel_flushconfig_route),
        )
}

fn require_non_empty<'a>(value: &'a str, field: &str) -> ApiResult<&'a str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ApiError::BadRequest(format!("`{field}` must not be empty")));
    }
    Ok(trimmed)
}

fn redact_audit_args(raw_args: &[String]) -> Vec<String> {
    redact_secrets("SENTINEL", raw_args)
        .into_iter()
        .map(|arg| {
            if arg.chars().count() <= MAX_AUDIT_ARG_CHARS {
                arg
            } else {
                let mut shortened: String = arg.chars().take(MAX_AUDIT_ARG_CHARS).collect();
                shortened.push('…');
                shortened
            }
        })
        .collect()
}

struct SentinelMutationCheck<'a> {
    account: &'a str,
    server: &'a RedisServer,
    origin: &'a Origin,
    headers: &'a HeaderMap,
    confirm: Option<&'a str>,
    redacted_args: &'a [String],
}

async fn authorize_write_lock(state: &AppState, check: SentinelMutationCheck<'_>) -> ApiResult<Option<&'static str>> {
    let policy = state.policy();
    let unlocked = state
        .unlocks
        .active_with(check.account, &check.server.id, policy.max_unlock_window);
    let confirmed = if !check.server.write_locked() || unlocked {
        None
    } else {
        let strictness = confirm_strictness(check.server, &DangerKind::WriteLocked);
        let strictness_name = match strictness {
            ConfirmStrictness::Click => "click",
            ConfirmStrictness::TypeName => "type_name",
        };
        let answer = check.confirm.map(str::trim).unwrap_or_default();
        let answered = match strictness {
            ConfirmStrictness::Click => !answer.is_empty(),
            ConfirmStrictness::TypeName => answer == check.server.name.trim(),
        };
        if !answered {
            state
                .prom_metrics
                .record_redis_command(RedisCommandOutcome::ConfirmRequired, 1);
            state.audit.record(
                check.account,
                check.origin,
                Event::Command(audit::CommandLine {
                    server: ServerRef::from(check.server),
                    db: 0,
                    command: "SENTINEL".to_string(),
                    args: check.redacted_args.to_vec(),
                    count: 1,
                    outcome: audit::Outcome::ConfirmRequired,
                    kind: Some("write_locked"),
                    confirm: Some(strictness_name),
                    error: None,
                }),
            );
            return Err(ApiError::ConfirmationRequired {
                kind: DangerKind::WriteLocked.i18n_key().to_string(),
                strictness: strictness_name,
            });
        }
        Some(strictness_name)
    };
    state
        .check_command_approval(CommandApprovalCheck {
            account: check.account,
            server: check.server,
            db: 0,
            command: "SENTINEL",
            args: check.redacted_args,
            danger_kind: confirmed.map(|_| DangerKind::WriteLocked.i18n_key().to_string()),
            unlocked,
            confirm: check.confirm,
            origin: check.origin,
            headers: check.headers,
        })
        .await?;
    Ok(confirmed)
}

fn refuse_sentinel_write(
    state: &AppState,
    account: &str,
    server: &RedisServer,
    origin: &Origin,
    action: &'static str,
) -> ApiResult<()> {
    if let Err(err) = refuse_read_only_on(state, account, server, origin, action) {
        state.prom_metrics.record_redis_command(RedisCommandOutcome::Denied, 1);
        return Err(err);
    }
    Ok(())
}

fn record_sentinel_read<T, E: ToString>(state: &AppState, result: Result<T, E>) -> ApiResult<T> {
    match result {
        Ok(value) => {
            state.prom_metrics.record_redis_command(RedisCommandOutcome::Ok, 1);
            Ok(value)
        }
        Err(err) => {
            state.prom_metrics.record_redis_command(RedisCommandOutcome::Error, 1);
            Err(ApiError::Upstream(err.to_string()))
        }
    }
}

fn record_sentinel_command(
    state: &AppState,
    account: &str,
    origin: &Origin,
    server: &RedisServer,
    redacted_args: Vec<String>,
    confirmed: Option<&'static str>,
    error: Option<String>,
) {
    state.prom_metrics.record_redis_command(
        if error.is_none() {
            RedisCommandOutcome::Ok
        } else {
            RedisCommandOutcome::Error
        },
        1,
    );
    state.audit.record(
        account,
        origin,
        Event::Command(audit::CommandLine {
            server: ServerRef::from(server),
            db: 0,
            command: "SENTINEL".to_string(),
            args: redacted_args,
            count: 1,
            outcome: if confirmed.is_some() {
                audit::Outcome::Confirmed
            } else {
                audit::Outcome::Allowed
            },
            kind: confirmed.map(|_| "write_locked"),
            confirm: confirmed,
            error,
        }),
    );
}

fn broadcast_error(result: &Result<Vec<SentinelReply>, ConnectionError>) -> Option<String> {
    match result {
        Err(err) => Some(err.to_string()),
        Ok(replies) => {
            let (_, failed) = summarize_replies(replies);
            (!failed.is_empty()).then(|| failed.join("; "))
        }
    }
}

fn wire_replies(replies: Vec<SentinelReply>) -> Json<SentinelRepliesWireResponse> {
    Json(SentinelRepliesWireResponse {
        replies: replies.into_iter().map(SentinelReplyWire::from).collect(),
    })
}

async fn sentinel_info_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<SentinelInfoWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    note_server(&state, &origin, &server.id);

    let masters = record_sentinel_read(&state, sentinel_masters(&server).await)?;
    let wanted = server.master_name.as_deref().filter(|n| !n.is_empty());
    let chosen_master = match wanted {
        Some(wanted) => masters
            .iter()
            .find(|m| m.name == wanted)
            .or_else(|| masters.first())
            .map(|m| m.name.clone()),
        None => masters.first().map(|m| m.name.clone()),
    };
    let replicas = match chosen_master.as_deref() {
        Some(name) => sentinel_replicas(&server, name).await.unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(Json(SentinelInfoWireResponse {
        masters,
        chosen_master,
        replicas,
    }))
}

async fn sentinel_masters_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<SentinelMastersWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    note_server(&state, &origin, &server.id);

    let masters = record_sentinel_read(&state, sentinel_masters(&server).await)?;
    Ok(Json(SentinelMastersWireResponse { masters }))
}

async fn sentinel_replicas_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<SentinelMasterWireRequest>,
) -> ApiResult<Json<SentinelReplicasWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    let master_name = require_non_empty(&req.master_name, "master_name")?;
    note_server(&state, &origin, &server.id);

    let replicas = record_sentinel_read(&state, sentinel_replicas(&server, master_name).await)?;
    Ok(Json(SentinelReplicasWireResponse { replicas }))
}

async fn sentinel_sentinels_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<SentinelMasterWireRequest>,
) -> ApiResult<Json<SentinelPeersWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    let master_name = require_non_empty(&req.master_name, "master_name")?;
    note_server(&state, &origin, &server.id);

    let sentinels = record_sentinel_read(&state, sentinel_sentinels(&server, master_name).await)?;
    Ok(Json(SentinelPeersWireResponse { sentinels }))
}

async fn sentinel_ckquorum_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<SentinelMasterWireRequest>,
) -> ApiResult<Json<SentinelRepliesWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    let master_name = require_non_empty(&req.master_name, "master_name")?;
    note_server(&state, &origin, &server.id);

    let replies = record_sentinel_read(&state, sentinel_ckquorum(&server, master_name).await)?;
    Ok(wire_replies(replies))
}

async fn sentinel_failover_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<SentinelMasterWireRequest>,
) -> ApiResult<Json<SentinelFailoverWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    refuse_sentinel_write(&state, &account, &server, &origin, "sentinel_failover")?;
    let master_name = require_non_empty(&req.master_name, "master_name")?;
    note_server(&state, &origin, &server.id);

    let redacted_args = redact_audit_args(&["FAILOVER".to_string(), master_name.to_string()]);
    let confirmed = authorize_write_lock(
        &state,
        SentinelMutationCheck {
            account: &account,
            server: &server,
            origin: &origin,
            headers: &headers,
            confirm: req.confirm.as_deref(),
            redacted_args: &redacted_args,
        },
    )
    .await?;

    let result = sentinel_failover(&server, master_name).await;
    if result.is_ok() {
        get_connection_manager().remove_server(&server);
    }
    record_sentinel_command(
        &state,
        &account,
        &origin,
        &server,
        redacted_args,
        confirmed,
        result.as_ref().err().map(ToString::to_string),
    );
    let reply = result.map_err(|e| ApiError::Upstream(e.to_string()))?;
    tracing::info!(account, server = %server.id, master = master_name, "sentinel failover");
    Ok(Json(SentinelFailoverWireResponse { reply }))
}

async fn sentinel_monitor_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<SentinelMonitorWireRequest>,
) -> ApiResult<Json<SentinelRepliesWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    refuse_sentinel_write(&state, &account, &server, &origin, "sentinel_monitor")?;
    let master_name = require_non_empty(&req.master_name, "master_name")?;
    let ip = require_non_empty(&req.ip, "ip")?;
    if req.port == 0 || req.quorum == 0 {
        return Err(ApiError::BadRequest("`port` and `quorum` must be positive".to_string()));
    }
    note_server(&state, &origin, &server.id);

    let redacted_args = redact_audit_args(&[
        "MONITOR".to_string(),
        master_name.to_string(),
        ip.to_string(),
        req.port.to_string(),
        req.quorum.to_string(),
    ]);
    let confirmed = authorize_write_lock(
        &state,
        SentinelMutationCheck {
            account: &account,
            server: &server,
            origin: &origin,
            headers: &headers,
            confirm: req.confirm.as_deref(),
            redacted_args: &redacted_args,
        },
    )
    .await?;

    let result = sentinel_monitor(&server, master_name, ip, req.port, req.quorum).await;
    if result.is_ok() {
        get_connection_manager().remove_server(&server);
    }
    record_sentinel_command(
        &state,
        &account,
        &origin,
        &server,
        redacted_args,
        confirmed,
        broadcast_error(&result),
    );
    let replies = result.map_err(|e| ApiError::Upstream(e.to_string()))?;
    tracing::info!(account, server = %server.id, master = master_name, "sentinel monitor");
    Ok(wire_replies(replies))
}

async fn sentinel_set_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<SentinelSetWireRequest>,
) -> ApiResult<Json<SentinelRepliesWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    refuse_sentinel_write(&state, &account, &server, &origin, "sentinel_set")?;
    let master_name = require_non_empty(&req.master_name, "master_name")?;
    if req.options.is_empty() {
        return Err(ApiError::BadRequest("`options` must not be empty".to_string()));
    }
    let mut normalized_options = Vec::with_capacity(req.options.len());
    for (option, value) in &req.options {
        let opt = option.trim().to_ascii_lowercase();
        if !SENTINEL_SET_OPTIONS.contains(&opt.as_str()) {
            return Err(ApiError::BadRequest(format!(
                "unsupported SENTINEL SET option `{option}`"
            )));
        }
        normalized_options.push((opt, value.clone()));
    }
    note_server(&state, &origin, &server.id);

    let mut raw_args = Vec::with_capacity(2 + normalized_options.len() * 2);
    raw_args.push("SET".to_string());
    raw_args.push(master_name.to_string());
    for (opt, val) in &normalized_options {
        raw_args.push(opt.clone());
        raw_args.push(val.clone());
    }
    let redacted_args = redact_audit_args(&raw_args);
    let confirmed = authorize_write_lock(
        &state,
        SentinelMutationCheck {
            account: &account,
            server: &server,
            origin: &origin,
            headers: &headers,
            confirm: req.confirm.as_deref(),
            redacted_args: &redacted_args,
        },
    )
    .await?;

    let result = sentinel_set(&server, master_name, &normalized_options).await;
    record_sentinel_command(
        &state,
        &account,
        &origin,
        &server,
        redacted_args,
        confirmed,
        broadcast_error(&result),
    );
    let replies = result.map_err(|e| ApiError::Upstream(e.to_string()))?;
    tracing::info!(account, server = %server.id, master = master_name, count = normalized_options.len(), "sentinel set");
    Ok(wire_replies(replies))
}

async fn sentinel_remove_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<SentinelMasterWireRequest>,
) -> ApiResult<Json<SentinelRepliesWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    refuse_sentinel_write(&state, &account, &server, &origin, "sentinel_remove")?;
    let master_name = require_non_empty(&req.master_name, "master_name")?;
    note_server(&state, &origin, &server.id);

    let redacted_args = redact_audit_args(&["REMOVE".to_string(), master_name.to_string()]);
    let confirmed = authorize_write_lock(
        &state,
        SentinelMutationCheck {
            account: &account,
            server: &server,
            origin: &origin,
            headers: &headers,
            confirm: req.confirm.as_deref(),
            redacted_args: &redacted_args,
        },
    )
    .await?;

    let result = sentinel_remove(&server, master_name).await;
    if result.is_ok() {
        get_connection_manager().remove_server(&server);
    }
    record_sentinel_command(
        &state,
        &account,
        &origin,
        &server,
        redacted_args,
        confirmed,
        broadcast_error(&result),
    );
    let replies = result.map_err(|e| ApiError::Upstream(e.to_string()))?;
    tracing::info!(account, server = %server.id, master = master_name, "sentinel remove");
    Ok(wire_replies(replies))
}

async fn sentinel_reset_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<SentinelResetWireRequest>,
) -> ApiResult<Json<SentinelRepliesWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    refuse_sentinel_write(&state, &account, &server, &origin, "sentinel_reset")?;
    let pattern = require_non_empty(&req.pattern, "pattern")?;
    note_server(&state, &origin, &server.id);

    let redacted_args = redact_audit_args(&["RESET".to_string(), pattern.to_string()]);
    let confirmed = authorize_write_lock(
        &state,
        SentinelMutationCheck {
            account: &account,
            server: &server,
            origin: &origin,
            headers: &headers,
            confirm: req.confirm.as_deref(),
            redacted_args: &redacted_args,
        },
    )
    .await?;

    let result = sentinel_reset(&server, pattern).await;
    if result.is_ok() {
        get_connection_manager().remove_server(&server);
    }
    record_sentinel_command(
        &state,
        &account,
        &origin,
        &server,
        redacted_args,
        confirmed,
        broadcast_error(&result),
    );
    let replies = result.map_err(|e| ApiError::Upstream(e.to_string()))?;
    tracing::info!(account, server = %server.id, pattern, "sentinel reset");
    Ok(wire_replies(replies))
}

async fn sentinel_flushconfig_route(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<SentinelConfirmWireRequest>>,
) -> ApiResult<Json<SentinelRepliesWireResponse>> {
    let mut origin = Origin::new(peer, &headers);
    let account = authorize(&state, &headers, &mut origin).await?;
    let server = visible_server(&state.accounts, &id, &account)?;
    refuse_sentinel_write(&state, &account, &server, &origin, "sentinel_flushconfig")?;
    note_server(&state, &origin, &server.id);

    let confirm = body.as_ref().and_then(|Json(req)| req.confirm.as_deref());
    let redacted_args = vec!["FLUSHCONFIG".to_string()];
    let confirmed = authorize_write_lock(
        &state,
        SentinelMutationCheck {
            account: &account,
            server: &server,
            origin: &origin,
            headers: &headers,
            confirm,
            redacted_args: &redacted_args,
        },
    )
    .await?;

    let result = sentinel_flushconfig(&server).await;
    record_sentinel_command(
        &state,
        &account,
        &origin,
        &server,
        redacted_args,
        confirmed,
        broadcast_error(&result),
    );
    let replies = result.map_err(|e| ApiError::Upstream(e.to_string()))?;
    tracing::info!(account, server = %server.id, "sentinel flushconfig");
    Ok(wire_replies(replies))
}
