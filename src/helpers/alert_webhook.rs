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

//! Background HTTP POST delivery for triggered server threshold alerts.

use super::proxy::app_proxy;
use gpui::App;
use std::time::Duration;
use tracing::{debug, warn};
use zedis_core::alerts::{
    AlertWebhookPayload, redact_webhook_url_in_text, validate_alert_webhook_url, webhook_host_label,
};

const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ERROR_BODY_BYTES: u64 = 64 * 1024;
const ERROR_SNIPPET_CHARS: usize = 200;

fn build_webhook_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(WEBHOOK_TIMEOUT))
        .proxy(app_proxy())
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .new_agent()
}

fn redact_webhook_text(raw_url: &str, validated_url: &str, text: &str) -> String {
    let redacted = redact_webhook_url_in_text(validated_url, text);
    if raw_url.trim() == validated_url {
        redacted
    } else {
        redact_webhook_url_in_text(raw_url, &redacted)
    }
}

pub(crate) fn send_alert_webhook_with_agent(
    agent: &ureq::Agent,
    url: &str,
    payload: &AlertWebhookPayload,
) -> Result<(), String> {
    let validated_url = validate_alert_webhook_url(url)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "webhook URL is empty".to_string())?;
    let body =
        serde_json::to_string(payload).map_err(|err| redact_webhook_text(url, &validated_url, &err.to_string()))?;
    let response = agent
        .post(&validated_url)
        .header("Content-Type", "application/json")
        .send(body.as_str())
        .map_err(|err| redact_webhook_text(url, &validated_url, &err.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        let raw_body = response
            .into_body()
            .with_config()
            .limit(MAX_ERROR_BODY_BYTES)
            .read_to_string()
            .unwrap_or_default();
        let redacted_body = redact_webhook_text(url, &validated_url, &raw_body);
        let snippet: String = redacted_body.chars().take(ERROR_SNIPPET_CHARS).collect();
        return Err(if snippet.is_empty() {
            format!("HTTP {}", status.as_u16())
        } else {
            format!("HTTP {}: {snippet}", status.as_u16())
        });
    }
    Ok(())
}

/// Dispatch newly triggered alert payloads to `url` off the GPUI UI thread.
///
/// Failures are logged as warnings without blocking the UI or spamming toasts.
pub fn dispatch_alert_webhooks(url: String, payloads: Vec<AlertWebhookPayload>, cx: &App) {
    if payloads.is_empty() || url.trim().is_empty() {
        return;
    }
    let host = webhook_host_label(&url);
    cx.background_executor()
        .spawn(async move {
            let agent = build_webhook_agent();
            for payload in payloads {
                match send_alert_webhook_with_agent(&agent, &url, &payload) {
                    Ok(()) => {
                        debug!(
                            server_id = %payload.server_id,
                            host = %host,
                            metric = payload.metric.as_str(),
                            "alert webhook delivered"
                        );
                    }
                    Err(err) => {
                        warn!(
                            server_id = %payload.server_id,
                            host = %host,
                            metric = payload.metric.as_str(),
                            error = %err,
                            "alert webhook delivery failed"
                        );
                    }
                }
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::set_configured_proxy;
    use crate::test_support::hold_the_proxy;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use zedis_core::alerts::{AlertComparator, AlertMetric, TriggeredAlert};

    fn sample_payload() -> AlertWebhookPayload {
        let alert = TriggeredAlert {
            metric: AlertMetric::MemoryPercent,
            comparator: AlertComparator::Above,
            threshold: 85.0,
            observed: 91.5,
            triggered_at_ms: 1_700_000_000_000,
        };
        AlertWebhookPayload::from_triggered("srv-1", "prod", &alert, "prod: memory 91.5% (> 85.0%)")
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        let mut raw = Vec::new();
        let mut buf = [0u8; 1024];
        let header_end = loop {
            let n = stream.read(&mut buf).expect("read request");
            assert!(n > 0, "unexpected EOF before HTTP headers completed");
            raw.extend_from_slice(&buf[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8_lossy(&raw[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, val) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| val.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while raw.len() < header_end + content_length {
            let n = stream.read(&mut buf).expect("read request body");
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&raw).to_string()
    }

    #[test]
    fn send_alert_webhook_posts_json_and_handles_http_errors() {
        let _proxy_guard = hold_the_proxy();
        set_configured_proxy("none");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let addr = listener.local_addr().expect("local addr");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let req = read_http_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .expect("write response");
            let _ = stream.flush();
            req
        });

        let agent = build_webhook_agent();
        let url = format!("http://{addr}/alerts");
        send_alert_webhook_with_agent(&agent, &url, &sample_payload()).expect("webhook POST succeeds");

        let raw_request = handle.join().expect("server thread");
        let lower = raw_request.to_ascii_lowercase();
        assert!(raw_request.starts_with("POST /alerts HTTP/"), "{raw_request}");
        assert!(lower.contains("content-type: application/json"), "{raw_request}");
        let body = raw_request.split("\r\n\r\n").nth(1).unwrap_or("");
        let json: serde_json::Value = serde_json::from_str(body).expect("valid JSON body");
        assert_eq!(json["event"], "zedis.alert.triggered");
        assert_eq!(json["server_id"], "srv-1");
        assert_eq!(json["server_name"], "prod");
        assert_eq!(json["metric"], "memory_percent");
        assert_eq!(json["comparator"], "above");
        assert_eq!(json["threshold"], 85.0);
        assert_eq!(json["observed_value"], 91.5);
        assert_eq!(json["triggered_at_ms"], 1_700_000_000_000_i64);

        // Non-2xx returns Err without panicking.
        let err_listener = TcpListener::bind("127.0.0.1:0").expect("bind err server");
        let err_addr = err_listener.local_addr().expect("err addr");
        let err_handle = std::thread::spawn(move || {
            let (mut stream, _) = err_listener.accept().expect("accept");
            let _ = read_http_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndown")
                .expect("write 502 response");
            let _ = stream.flush();
        });
        let err = send_alert_webhook_with_agent(&agent, &format!("http://{err_addr}/alerts"), &sample_payload())
            .expect_err("non-2xx returns Err");
        assert!(err.contains("502"), "{err}");
        err_handle.join().expect("err thread");

        // Cloud metadata endpoints, link-local ranges, and URL userinfo are refused prior to dialing.
        for bad_url in [
            "http://169.254.169.254/latest/secret?token=SECRET_Q",
            "http://169.254.0.1/services/T123/SECRET",
            "http://100.100.100.200/latest/meta-data/?key=SECRET",
            "http://metadata/computeMetadata/v1/SECRET",
            "http://metadata.goog/computeMetadata/v1/SECRET",
            "http://metadata.google.internal/computeMetadata/v1/SECRET",
            "http://[fd00:ec2::254]/latest/SECRET",
            "http://[fe80::1]/latest/SECRET",
            "https://user:pass@hooks.slack.com/services/T000/B000/SECRET?token=XYZ",
        ] {
            let blocked =
                send_alert_webhook_with_agent(&agent, bad_url, &sample_payload()).expect_err("SSRF/userinfo blocked");
            assert!(
                !blocked.contains("SECRET")
                    && !blocked.contains("user")
                    && !blocked.contains("pass")
                    && !blocked.contains("XYZ"),
                "error leaked secret URL fragment: {blocked}"
            );
        }

        // HTTP redirects are never followed (prevents redirect-based SSRF).
        let redirect_target_listener = TcpListener::bind("127.0.0.1:0").expect("bind redirect target");
        let redirect_target_addr = redirect_target_listener.local_addr().expect("redirect target addr");
        let redirect_listener = TcpListener::bind("127.0.0.1:0").expect("bind redirect server");
        let redirect_addr = redirect_listener.local_addr().expect("redirect addr");
        let redirect_handle = std::thread::spawn(move || {
            let (mut stream, _) = redirect_listener.accept().expect("accept");
            let _ = read_http_request(&mut stream);
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{redirect_target_addr}/latest/meta-data/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).expect("write 302 response");
            let _ = stream.flush();
        });
        let redirect_err = send_alert_webhook_with_agent(
            &agent,
            &format!("http://{redirect_addr}/services/T000/B000/SECRET_REDIR"),
            &sample_payload(),
        )
        .expect_err("redirect response must return Err");
        assert!(redirect_err.contains("302"), "{redirect_err}");
        assert!(!redirect_err.contains("SECRET_REDIR"), "{redirect_err}");
        redirect_handle.join().expect("redirect thread");
        redirect_target_listener
            .set_nonblocking(true)
            .expect("nonblocking redirect target");
        assert!(
            redirect_target_listener.accept().is_err(),
            "redirect target must never be dialed"
        );

        set_configured_proxy("");
    }

    #[test]
    fn send_alert_webhook_redacts_secrets_in_http_error_bodies_and_transport_errors() {
        let _proxy_guard = hold_the_proxy();
        set_configured_proxy("none");

        // 1. HTTP error body echoing full URL + path + query secret across the 200-char boundary.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind echo err server");
        let addr = listener.local_addr().expect("echo addr");
        let secret_path = "/services/T000/B000/BEARER_SECRET_VALUE";
        let secret_query = "key=WECOM_SECRET_TOKEN_XYZ";
        let url = format!("http://{addr}{secret_path}?{secret_query}");
        let echoed_url = url.clone();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = read_http_request(&mut stream);
            let padding = "x".repeat(140);
            let body = format!("{padding} failed calling {echoed_url} and {secret_path}?{secret_query}");
            let resp = format!(
                "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).expect("write 404 response");
            let _ = stream.flush();
        });

        let agent = build_webhook_agent();
        let err = send_alert_webhook_with_agent(&agent, &url, &sample_payload()).expect_err("404 returns Err");
        assert!(err.starts_with("HTTP 404:"), "{err}");
        assert!(!err.contains("BEARER_SECRET_VALUE"), "secret path leaked: {err}");
        assert!(!err.contains("WECOM_SECRET_TOKEN_XYZ"), "secret query leaked: {err}");
        assert!(!err.contains(secret_path), "raw path leaked: {err}");
        assert!(err.contains("<redacted>"), "expected redacted marker: {err}");
        handle.join().expect("echo thread");

        // 2. ureq transport error that embeds the URI (RequireHttpsOnly on http:// URL).
        let https_only_agent = ureq::Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .build()
            .new_agent();
        let transport_err = send_alert_webhook_with_agent(&https_only_agent, &url, &sample_payload())
            .expect_err("https_only rejects http URI");
        assert!(!transport_err.contains("BEARER_SECRET_VALUE"), "{transport_err}");
        assert!(!transport_err.contains("WECOM_SECRET_TOKEN_XYZ"), "{transport_err}");
        assert!(!transport_err.contains(secret_path), "{transport_err}");
        assert!(transport_err.contains("<redacted>"), "{transport_err}");

        set_configured_proxy("");
    }
}
