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

//! The account page's requests, and the bridge's views they read
//! ([`BridgeAccounts`]).

use super::*;

/// What a refused account request stands for. The bridge's message travels
/// with it, for the refusals the page has no words of its own for.
pub(super) fn account_failure(status: u16, bytes: &[u8]) -> BridgeAccountError {
    let kind = match status {
        400 => BridgeAccountErrorKind::Invalid,
        403 => BridgeAccountErrorKind::Refused,
        404 => BridgeAccountErrorKind::NotFound,
        409 => BridgeAccountErrorKind::Conflict,
        429 => BridgeAccountErrorKind::TooManyAttempts,
        _ => BridgeAccountErrorKind::Failed,
    };
    BridgeAccountError::new(kind, failure(status, bytes).message)
}

fn json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|e| e.to_string())
}

fn nothing(_: &[u8]) -> Result<(), String> {
    Ok(())
}

/// `/v1/admin/audit` with what `query` narrows by, each value encoded.
fn audit_path(query: &BridgeAuditQuery) -> String {
    let mut params = Vec::new();
    if let Some(account) = &query.account {
        params.push(format!("account={}", segment(account)));
    }
    if let Some(event) = &query.event {
        params.push(format!("event={}", segment(event)));
    }
    if let Some(server) = &query.server {
        params.push(format!("server={}", segment(server)));
    }
    if let Some(since) = query.since_ms {
        params.push(format!("since_ms={since}"));
    }
    if let Some(before) = &query.before {
        params.push(format!("before={}", segment(before)));
    }
    if params.is_empty() {
        "/v1/admin/audit".to_string()
    } else {
        format!("/v1/admin/audit?{}", params.join("&"))
    }
}

impl BridgeAccounts for HttpBridgeTransport {
    fn account(&self) -> BridgeAccountResult<BridgeOwnAccount> {
        self.account_call("GET", "/v1/account".to_string(), None, json)
    }

    fn change_password(&self, current: String, new: String) -> BridgeAccountResult<()> {
        self.account_call_body(
            "POST",
            "/v1/account/password".to_string(),
            &PasswordWireRequest { current, new },
            nothing,
        )
    }

    fn setup_mfa(&self) -> BridgeAccountResult<BridgeMfaSetup> {
        self.account_call(
            "POST",
            "/v1/account/mfa/setup".to_string(),
            Some("{}".to_string()),
            json,
        )
    }

    fn enable_mfa(&self, code: String) -> BridgeAccountResult<Vec<String>> {
        self.account_call_body(
            "POST",
            "/v1/account/mfa/enable".to_string(),
            &MfaCodeWireRequest { code },
            |bytes| json::<MfaEnableWireResponse>(bytes).map(|r| r.recovery_codes),
        )
    }

    fn disable_mfa(&self, password: String, code: String) -> BridgeAccountResult<()> {
        self.account_call_body(
            "POST",
            "/v1/account/mfa/disable".to_string(),
            &MfaDisableWireRequest { password, code },
            nothing,
        )
    }

    fn reset_mfa(&self, name: String) -> BridgeAccountResult<()> {
        let path = format!("/v1/admin/accounts/{}/mfa", segment(&name));
        self.account_call("DELETE", path, None, nothing)
    }

    fn issue_token(
        &self,
        account: Option<String>,
        name: String,
        expires: Option<String>,
    ) -> BridgeAccountResult<String> {
        let path = match &account {
            None => "/v1/account/tokens".to_string(),
            Some(account) => format!("/v1/admin/accounts/{}/tokens", segment(account)),
        };
        self.account_call_body("POST", path, &IssueTokenWireRequest { name, expires }, |bytes| {
            json::<IssueTokenWireResponse>(bytes).map(|made| made.token)
        })
    }

    fn revoke_token(&self, account: Option<String>, name: String) -> BridgeAccountResult<()> {
        let path = match &account {
            None => format!("/v1/account/tokens/{}", segment(&name)),
            Some(account) => format!("/v1/admin/accounts/{}/tokens/{}", segment(account), segment(&name)),
        };
        self.account_call("DELETE", path, None, nothing)
    }

    fn accounts(&self) -> BridgeAccountResult<Vec<BridgeAccount>> {
        self.account_call("GET", "/v1/admin/accounts".to_string(), None, json)
    }

    fn update_account(&self, name: String, change: BridgeAccountChange) -> BridgeAccountResult<BridgeAccount> {
        let path = format!("/v1/admin/accounts/{}", segment(&name));
        self.account_call_body("PATCH", path, &change, json)
    }

    fn owned(&self, name: String) -> BridgeAccountResult<BridgeOwned> {
        let path = format!("/v1/admin/accounts/{}/owned", segment(&name));
        self.account_call("GET", path, None, json)
    }

    fn delete_account(&self, name: String, private: BridgeDisposition) -> BridgeAccountResult<()> {
        let path = format!("/v1/admin/accounts/{}", segment(&name));
        let call = self.account_call_body("DELETE", path, &HandoverWireRequest { private }, nothing);
        self.then_list_servers_again(call)
    }

    fn orphans(&self) -> BridgeAccountResult<Vec<BridgeOrphans>> {
        self.account_call("GET", "/v1/admin/orphans".to_string(), None, json)
    }

    fn audit(&self, query: BridgeAuditQuery) -> BridgeAccountResult<BridgeAuditPage> {
        self.account_call("GET", audit_path(&query), None, |bytes| {
            json::<AuditPageWire<serde_json::Value>>(bytes).map(|page| BridgeAuditPage {
                lines: page.lines.iter().map(serde_json::Value::to_string).collect(),
                next: page.next,
                stopped_early: page.stopped_early,
            })
        })
    }

    fn clients(&self) -> BridgeAccountResult<BridgeClients> {
        self.account_call("GET", "/v1/clients".to_string(), None, |bytes| {
            json::<ClientsWireResponse>(bytes).map(|body| BridgeClients {
                process: body.process,
                window_secs: body.window_secs,
                clients: body
                    .clients
                    .into_iter()
                    .map(|client| BridgeClient {
                        account: client.account,
                        kind: client.kind,
                        token: client.token,
                        peer: client.peer,
                        forwarded_for: client.forwarded_for,
                        seen_at: client.seen_at,
                        servers: client.servers.into_iter().map(|server| server.name).collect(),
                    })
                    .collect(),
            })
        })
    }

    fn settle_orphans(&self, owner: String, private: BridgeDisposition) -> BridgeAccountResult<()> {
        let path = format!("/v1/admin/orphans/{}", segment(&owner));
        let call = self.account_call_body("POST", path, &HandoverWireRequest { private }, nothing);
        self.then_list_servers_again(call)
    }

    fn reset_link(&self, name: String) -> BridgeAccountResult<BridgeNewInvite> {
        let path = format!("/v1/admin/accounts/{}/reset", segment(&name));
        self.account_call("POST", path, Some("{}".to_string()), json)
    }

    fn invites(&self) -> BridgeAccountResult<Vec<BridgeInvite>> {
        self.account_call("GET", "/v1/admin/invites".to_string(), None, json)
    }

    fn create_invite(
        &self,
        role: BridgeRole,
        servers: Option<Vec<String>>,
        proxy: bool,
        days: u64,
    ) -> BridgeAccountResult<BridgeNewInvite> {
        self.account_call_body(
            "POST",
            "/v1/admin/invites".to_string(),
            &CreateInviteWireRequest {
                role,
                servers,
                proxy,
                days: Some(days),
            },
            json,
        )
    }

    fn revoke_invite(&self, id: String) -> BridgeAccountResult<()> {
        let path = format!("/v1/admin/invites/{}", segment(&id));
        self.account_call("DELETE", path, None, nothing)
    }

    fn signups(&self) -> BridgeAccountResult<Vec<BridgeSignup>> {
        self.account_call("GET", "/v1/admin/signups".to_string(), None, json)
    }

    fn approve_signup(
        &self,
        id: String,
        role: BridgeRole,
        servers: Option<Vec<String>>,
    ) -> BridgeAccountResult<BridgeAccount> {
        let path = format!("/v1/admin/signups/{}/approve", segment(&id));
        self.account_call_body("POST", path, &ApproveSignupWireRequest { role, servers }, json)
    }

    fn reject_signup(&self, id: String) -> BridgeAccountResult<()> {
        let path = format!("/v1/admin/signups/{}", segment(&id));
        self.account_call("DELETE", path, None, nothing)
    }

    fn invite_link(&self, code: &str) -> String {
        format!("{}/#invite={code}", self.base_url)
    }
}

impl HttpBridgeTransport {
    /// `call`, and once it succeeds the server list read again at once.
    fn then_list_servers_again(&self, call: BridgeAccountResult<()>) -> BridgeAccountResult<()> {
        let wake = self.server_list_wake.sender.clone();
        Box::pin(async move {
            let result = call.await;
            if result.is_ok() {
                let _ = wake.unbounded_send(());
            }
            result
        })
    }

    fn account_call_body<B: serde::Serialize, T: Send + 'static>(
        &self,
        method: &'static str,
        path: String,
        body: &B,
        read: fn(&[u8]) -> Result<T, String>,
    ) -> BridgeAccountResult<T> {
        match serde_json::to_string(body) {
            Ok(encoded) => self.account_call(method, path, Some(encoded), read),
            Err(e) => Box::pin(async move {
                Err(BridgeAccountError::new(
                    BridgeAccountErrorKind::Failed,
                    format!("could not encode request JSON: {e}"),
                ))
            }),
        }
    }

    /// One account request: `method` on `path`, with optional JSON `body`.
    fn account_call<T: Send + 'static>(
        &self,
        method: &'static str,
        path: String,
        body: Option<String>,
        read: fn(&[u8]) -> Result<T, String>,
    ) -> BridgeAccountResult<T> {
        let client = self.client.clone();
        let url = format!("{}{path}", self.base_url);
        Box::pin(async move {
            let body = body.unwrap_or_default();
            let (status, bytes) = Self::call(client, method, url, body)
                .await
                .map_err(|e| BridgeAccountError::new(BridgeAccountErrorKind::Failed, e.message))?;
            if !(200..300).contains(&status) {
                return Err(account_failure(status, &bytes));
            }
            read(&bytes).map_err(|e| {
                BridgeAccountError::new(
                    BridgeAccountErrorKind::Failed,
                    format!("the bridge's answer could not be read: {e}"),
                )
            })
        })
    }
}
