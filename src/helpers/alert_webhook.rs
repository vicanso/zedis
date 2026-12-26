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
use zedis_core::alerts::{AlertWebhookPayload, validate_alert_webhook_url, webhook_host_label};

const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(5);

fn build_webhook_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(WEBHOOK_TIMEOUT))
        .proxy(app_proxy())
        .http_status_as_error(false)
        .build()
        .new_agent()
}

pub(crate) fn send_alert_webhook_with_agent(
    agent: &ureq::Agent,
    url: &str,
    payload: &AlertWebhookPayload,
) -> Result<(), String> {
    let validated_url = validate_alert_webhook_url(url)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "webhook URL is empty".to_string())?;
    let body = serde_json::to_string(payload).map_err(|err| err.to_string())?;
    let response = agent
        .post(&validated_url)
        .header("Content-Type", "application/json")
        .send(body.as_str())
        .map_err(|err| err.to_string())?;
    let status = response.status();
    if !status.is_success() {
        let snippet: String = response
            .into_body()
            .read_to_string()
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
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
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndown");
        });
        let err = send_alert_webhook_with_agent(&agent, &format!("http://{err_addr}/alerts"), &sample_payload())
            .expect_err("non-2xx returns Err");
        assert!(err.contains("502"), "{err}");
        err_handle.join().expect("err thread");

        // Cloud metadata endpoints are refused prior to dialing.
        let blocked = send_alert_webhook_with_agent(&agent, "http://169.254.169.254/latest", &sample_payload())
            .expect_err("metadata blocked");
        assert!(blocked.contains("metadata"), "{blocked}");

        set_configured_proxy("");
    }
}
