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

//! Connection importers for managed cloud CLI JSON exports:
//!
//! * **AWS ElastiCache** — `aws elasticache describe-cache-clusters`,
//!   `describe-replication-groups`, and `describe-serverless-caches`.
//! * **GCP Memorystore** — `gcloud redis instances list --format=json` (or
//!   `{"instances": [...]}`) and `gcloud redis clusters list --format=json`
//!   (or `{"clusters": [...]}`).
//! * **Azure Cache for Redis** — `az redis list` / `az redisenterprise list`
//!   arrays or ARM `{"value": [...]}` wrappers.

use super::{ImportError, RedisServer, SERVER_TYPE_CLUSTER};
use serde_json::Value;

const DEFAULT_REDIS_PORT: u16 = 6379;
const DEFAULT_AZURE_SSL_PORT: u16 = 6380;
const DEFAULT_AZURE_ENTERPRISE_PORT: u16 = 10_000;

enum ParsedItem {
    Server(Box<RedisServer>),
    MissingEndpoint,
    Skipped,
}

fn non_empty_str(obj: &Value, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_optional_port_raw(val: Option<&Value>) -> Result<Option<u16>, ImportError> {
    let Some(val) = val else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let parsed = val
        .as_u64()
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<u64>().ok()));
    match parsed {
        Some(p) if p <= u16::MAX as u64 => Ok(Some(p as u16)),
        _ => Err(ImportError::InvalidPort),
    }
}

fn parse_port(val: Option<&Value>, default_port: u16) -> Result<u16, ImportError> {
    match parse_optional_port_raw(val)? {
        None => Ok(default_port),
        Some(0) => Err(ImportError::InvalidPort),
        Some(p) => Ok(p),
    }
}

fn build_server(
    name: String,
    host: String,
    port: u16,
    tls: bool,
    server_type: Option<usize>,
    description: Option<String>,
) -> Result<ParsedItem, ImportError> {
    let server = RedisServer::finalize_import(RedisServer {
        name,
        host,
        port,
        tls: tls.then_some(true),
        server_type,
        description,
        ..Default::default()
    })?;
    Ok(ParsedItem::Server(Box::new(server)))
}

fn collect_cloud_items<'a, I, F>(items: I, mut parse: F) -> Result<Vec<RedisServer>, ImportError>
where
    I: IntoIterator<Item = &'a Value>,
    F: FnMut(&'a Value) -> Result<ParsedItem, ImportError>,
{
    let mut servers = Vec::new();
    let mut saw_missing_endpoint = false;
    for item in items {
        match parse(item)? {
            ParsedItem::Server(server) => servers.push(*server),
            ParsedItem::MissingEndpoint => saw_missing_endpoint = true,
            ParsedItem::Skipped => {}
        }
    }
    if !servers.is_empty() {
        return Ok(servers);
    }
    if saw_missing_endpoint {
        return Err(ImportError::MissingHost);
    }
    Err(ImportError::EmptyRedisInsight)
}

fn finalize_single_item(item: ParsedItem) -> Result<Vec<RedisServer>, ImportError> {
    match item {
        ParsedItem::Server(server) => Ok(vec![*server]),
        ParsedItem::MissingEndpoint => Err(ImportError::MissingHost),
        ParsedItem::Skipped => Err(ImportError::EmptyRedisInsight),
    }
}

// ─── AWS ElastiCache ─────────────────────────────────────────────────────────

fn aws_endpoint(obj: &Value) -> Result<Option<(String, u16)>, ImportError> {
    if !obj.is_object() {
        return Ok(None);
    }
    let Some(host) = non_empty_str(obj, "Address") else {
        return Ok(None);
    };
    let port = parse_port(obj.get("Port"), DEFAULT_REDIS_PORT)?;
    Ok(Some((host, port)))
}

fn parse_aws_cache_cluster(obj: &Value) -> Result<ParsedItem, ImportError> {
    if non_empty_str(obj, "Engine").is_some_and(|e| e.eq_ignore_ascii_case("memcached")) {
        return Ok(ParsedItem::Skipped);
    }
    let tls = obj.get("TransitEncryptionEnabled").and_then(Value::as_bool) == Some(true);
    let cluster_id = non_empty_str(obj, "CacheClusterId");

    if let Some(ep) = obj.get("ConfigurationEndpoint")
        && let Some((host, port)) = aws_endpoint(ep)?
    {
        let name = cluster_id.unwrap_or_else(|| host.clone());
        return build_server(name, host, port, tls, Some(SERVER_TYPE_CLUSTER), None);
    }

    if let Some(nodes) = obj.get("CacheNodes").and_then(Value::as_array) {
        for node in nodes {
            if let Some(ep) = node.get("Endpoint")
                && let Some((host, port)) = aws_endpoint(ep)?
            {
                let name = cluster_id.unwrap_or_else(|| host.clone());
                return build_server(name, host, port, tls, None, None);
            }
        }
    }

    Ok(ParsedItem::MissingEndpoint)
}

fn parse_aws_replication_group(obj: &Value) -> Result<ParsedItem, ImportError> {
    let tls = obj.get("TransitEncryptionEnabled").and_then(Value::as_bool) == Some(true);
    let cluster_enabled = obj.get("ClusterEnabled").and_then(Value::as_bool) == Some(true);
    let group_id = non_empty_str(obj, "ReplicationGroupId");
    let description = non_empty_str(obj, "Description");

    if let Some(ep) = obj.get("ConfigurationEndpoint")
        && let Some((host, port)) = aws_endpoint(ep)?
    {
        let name = group_id.unwrap_or_else(|| host.clone());
        return build_server(name, host, port, tls, Some(SERVER_TYPE_CLUSTER), description);
    }

    if let Some(node_groups) = obj.get("NodeGroups").and_then(Value::as_array) {
        for ng in node_groups {
            let endpoint = if let Some(ep) = ng.get("PrimaryEndpoint") {
                aws_endpoint(ep)?
            } else {
                None
            };
            let endpoint = match endpoint {
                Some(ep) => Some(ep),
                None => match ng.get("ReaderEndpoint") {
                    Some(ep) => aws_endpoint(ep)?,
                    None => None,
                },
            };
            if let Some((host, port)) = endpoint {
                let name = group_id.unwrap_or_else(|| host.clone());
                let server_type = cluster_enabled.then_some(SERVER_TYPE_CLUSTER);
                return build_server(name, host, port, tls, server_type, description);
            }
        }
    }

    Ok(ParsedItem::MissingEndpoint)
}

fn parse_aws_serverless_cache(obj: &Value) -> Result<ParsedItem, ImportError> {
    let cache_name = non_empty_str(obj, "ServerlessCacheName");
    let description = non_empty_str(obj, "Description").or_else(|| non_empty_str(obj, "ServerlessCacheDescription"));

    let endpoint = if let Some(ep) = obj.get("Endpoint") {
        aws_endpoint(ep)?
    } else {
        None
    };
    let endpoint = match endpoint {
        Some(ep) => Some(ep),
        None => match obj.get("ReaderEndpoint") {
            Some(ep) => aws_endpoint(ep)?,
            None => None,
        },
    };

    if let Some((host, port)) = endpoint {
        let name = cache_name.unwrap_or_else(|| host.clone());
        // AWS ElastiCache Serverless enforces TLS on every endpoint.
        return build_server(name, host, port, true, None, description);
    }

    Ok(ParsedItem::MissingEndpoint)
}

// ─── GCP Memorystore ─────────────────────────────────────────────────────────

fn has_connection_type(obj: &Value) -> bool {
    obj.get("connectionType").and_then(Value::as_str).is_some()
}

fn gcp_resource_id<'a>(name: &'a str, kind: &str) -> Option<&'a str> {
    let trimmed = name.trim();
    if !trimmed.starts_with("projects/") {
        return None;
    }
    let mut parts = trimmed.split('/').filter(|s| !s.is_empty());
    while let Some(seg) = parts.next() {
        if seg == kind {
            let id = parts.next()?;
            if parts.next().is_none() {
                return Some(id);
            }
            return None;
        }
    }
    None
}

fn looks_like_gcp_cluster(obj: &Value) -> bool {
    if !obj.is_object() || has_connection_type(obj) {
        return false;
    }
    obj.get("name")
        .and_then(Value::as_str)
        .is_some_and(|n| gcp_resource_id(n, "clusters").is_some())
        || obj.get("discoveryEndpoints").and_then(Value::as_array).is_some()
}

fn looks_like_gcp_instance(obj: &Value) -> bool {
    if !obj.is_object() || has_connection_type(obj) || looks_like_gcp_cluster(obj) {
        return false;
    }
    let has_gcp_name = obj
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|n| gcp_resource_id(n, "instances").is_some());
    let has_transit_with_endpoint = obj.get("transitEncryptionMode").and_then(Value::as_str).is_some()
        && (obj.get("host").is_some() || obj.get("port").is_some());
    has_gcp_name || has_transit_with_endpoint
}

fn gcp_name(obj: &Value, kind: &str, fallback_host: &str) -> String {
    non_empty_str(obj, "displayName")
        .or_else(|| {
            obj.get("name")
                .and_then(Value::as_str)
                .and_then(|n| gcp_resource_id(n, kind))
                .map(str::to_string)
        })
        .or_else(|| non_empty_str(obj, "name"))
        .unwrap_or_else(|| fallback_host.to_string())
}

fn gcp_tls_enabled(obj: &Value) -> bool {
    obj.get("transitEncryptionMode")
        .and_then(Value::as_str)
        .is_some_and(|m| m.to_ascii_uppercase().contains("SERVER_AUTHENTICATION"))
}

fn parse_gcp_instance(obj: &Value) -> Result<ParsedItem, ImportError> {
    if obj.get("host").is_none() && obj.get("discoveryEndpoints").and_then(Value::as_array).is_some() {
        return parse_gcp_cluster_with_kind(obj, "instances");
    }
    let Some(host) = non_empty_str(obj, "host") else {
        return Ok(ParsedItem::MissingEndpoint);
    };
    let port = parse_port(obj.get("port"), DEFAULT_REDIS_PORT)?;
    let name = gcp_name(obj, "instances", &host);
    let tls = gcp_tls_enabled(obj);
    build_server(name, host, port, tls, None, None)
}

fn parse_gcp_cluster(obj: &Value) -> Result<ParsedItem, ImportError> {
    parse_gcp_cluster_with_kind(obj, "clusters")
}

fn parse_gcp_cluster_with_kind(obj: &Value, kind: &str) -> Result<ParsedItem, ImportError> {
    let Some(endpoints) = obj.get("discoveryEndpoints").and_then(Value::as_array) else {
        return Ok(ParsedItem::MissingEndpoint);
    };
    for ep in endpoints {
        if let Some(host) = non_empty_str(ep, "address") {
            let port = parse_port(ep.get("port"), DEFAULT_REDIS_PORT)?;
            let name = gcp_name(obj, kind, &host);
            let tls = gcp_tls_enabled(obj);
            return build_server(name, host, port, tls, Some(SERVER_TYPE_CLUSTER), None);
        }
    }
    Ok(ParsedItem::MissingEndpoint)
}

// ─── Azure Cache for Redis ───────────────────────────────────────────────────

fn is_azure_redis_hostname(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower.ends_with(".redis.cache.windows.net")
        || lower.ends_with(".redisenterprise.cache.azure.net")
        || lower.ends_with(".redis.azure.net")
}

fn azure_props(obj: &Value) -> &Value {
    if obj.get("hostName").is_some() {
        obj
    } else {
        obj.get("properties").filter(|p| p.is_object()).unwrap_or(obj)
    }
}

fn has_azure_resource_type(obj: &Value) -> bool {
    obj.get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.to_ascii_lowercase().starts_with("microsoft.cache/"))
}

fn looks_like_azure_cache(obj: &Value) -> bool {
    if !obj.is_object() || has_connection_type(obj) {
        return false;
    }
    let props = azure_props(obj);
    let has_host_name = props.get("hostName").is_some();
    let has_azure_marker = props.get("sslPort").is_some()
        || props.get("enableNonSslPort").is_some()
        || props.get("clusteringPolicy").is_some()
        || props
            .get("hostName")
            .and_then(Value::as_str)
            .is_some_and(is_azure_redis_hostname);
    (has_host_name && has_azure_marker) || has_azure_resource_type(obj)
}

fn parse_azure_cache(obj: &Value) -> Result<ParsedItem, ImportError> {
    let props = azure_props(obj);
    let Some(host) = non_empty_str(props, "hostName") else {
        return Ok(ParsedItem::MissingEndpoint);
    };
    let db0 = props
        .get("databases")
        .or_else(|| obj.get("databases"))
        .and_then(Value::as_array)
        .and_then(|d| d.first());

    let name = non_empty_str(obj, "name")
        .or_else(|| non_empty_str(props, "name"))
        .unwrap_or_else(|| host.clone());
    let enable_non_ssl = props.get("enableNonSslPort").and_then(Value::as_bool);
    let ssl_port = parse_optional_port_raw(props.get("sslPort"))?;
    let port_val = props.get("port").or_else(|| db0.and_then(|d| d.get("port")));
    let client_protocol = props
        .get("clientProtocol")
        .or_else(|| db0.and_then(|d| d.get("clientProtocol")))
        .and_then(Value::as_str);

    let lower_host = host.to_ascii_lowercase();
    let is_enterprise = lower_host.ends_with(".redisenterprise.cache.azure.net")
        || lower_host.ends_with(".redis.azure.net")
        || props.get("clusteringPolicy").is_some()
        || db0.is_some()
        || obj
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("Microsoft.Cache/redisEnterprise"));

    let (port, tls) = if enable_non_ssl == Some(true) && matches!(ssl_port, None | Some(0)) {
        let port = match parse_optional_port_raw(port_val)? {
            Some(0) => return Err(ImportError::InvalidPort),
            Some(p) => p,
            None => DEFAULT_REDIS_PORT,
        };
        (port, false)
    } else if is_enterprise
        && ssl_port.is_none()
        && client_protocol.is_some_and(|p| p.eq_ignore_ascii_case("Plaintext"))
    {
        let port = match parse_optional_port_raw(port_val)? {
            Some(0) => return Err(ImportError::InvalidPort),
            Some(p) => p,
            None => DEFAULT_AZURE_ENTERPRISE_PORT,
        };
        (port, false)
    } else {
        let port = match ssl_port {
            Some(0) => return Err(ImportError::InvalidPort),
            Some(p) => p,
            None => {
                let raw_port = parse_optional_port_raw(port_val)?;
                if is_enterprise || raw_port == Some(DEFAULT_AZURE_ENTERPRISE_PORT) {
                    match raw_port {
                        Some(0) => return Err(ImportError::InvalidPort),
                        Some(p) => p,
                        None => DEFAULT_AZURE_ENTERPRISE_PORT,
                    }
                } else {
                    DEFAULT_AZURE_SSL_PORT
                }
            }
        };
        (port, true)
    };

    let shard_count = props.get("shardCount").and_then(Value::as_u64).unwrap_or(0);
    let clustering_policy = props
        .get("clusteringPolicy")
        .or_else(|| db0.and_then(|d| d.get("clusteringPolicy")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let is_cluster =
        shard_count > 0 || clustering_policy.is_some_and(|policy| !policy.eq_ignore_ascii_case("NoCluster"));

    build_server(name, host, port, tls, is_cluster.then_some(SERVER_TYPE_CLUSTER), None)
}

// ─── Top-level dispatcher ────────────────────────────────────────────────────

fn try_cloud_array(items: &[Value]) -> Result<Option<Vec<RedisServer>>, ImportError> {
    if items.is_empty() || items.iter().any(has_connection_type) {
        return Ok(None);
    }
    let has_cloud_item = items
        .iter()
        .any(|item| looks_like_gcp_cluster(item) || looks_like_gcp_instance(item) || looks_like_azure_cache(item));
    if !has_cloud_item {
        return Ok(None);
    }

    let servers = collect_cloud_items(items, |item| {
        if looks_like_gcp_cluster(item) {
            parse_gcp_cluster(item)
        } else if looks_like_gcp_instance(item) {
            parse_gcp_instance(item)
        } else if looks_like_azure_cache(item) {
            parse_azure_cache(item)
        } else {
            Ok(ParsedItem::Skipped)
        }
    })?;
    Ok(Some(servers))
}

fn try_cloud_object(obj: &Value) -> Result<Option<Vec<RedisServer>>, ImportError> {
    if has_connection_type(obj) {
        return Ok(None);
    }

    if let Some(clusters) = obj.get("CacheClusters").and_then(Value::as_array) {
        return collect_cloud_items(clusters, parse_aws_cache_cluster).map(Some);
    }
    if let Some(groups) = obj.get("ReplicationGroups").and_then(Value::as_array) {
        return collect_cloud_items(groups, parse_aws_replication_group).map(Some);
    }
    if let Some(caches) = obj.get("ServerlessCaches").and_then(Value::as_array) {
        return collect_cloud_items(caches, parse_aws_serverless_cache).map(Some);
    }
    if let Some(instances) = obj.get("instances").and_then(Value::as_array) {
        return collect_cloud_items(instances, parse_gcp_instance).map(Some);
    }
    if let Some(clusters) = obj.get("clusters").and_then(Value::as_array) {
        return collect_cloud_items(clusters, parse_gcp_cluster).map(Some);
    }
    if let Some(arm_items) = obj.get("value").and_then(Value::as_array) {
        if arm_items.is_empty() {
            return Err(ImportError::EmptyRedisInsight);
        }
        if arm_items.iter().any(looks_like_azure_cache) {
            return collect_cloud_items(arm_items, |item| {
                if looks_like_azure_cache(item) {
                    parse_azure_cache(item)
                } else {
                    Ok(ParsedItem::Skipped)
                }
            })
            .map(Some);
        }
        return Ok(None);
    }

    if looks_like_gcp_cluster(obj) {
        return finalize_single_item(parse_gcp_cluster(obj)?).map(Some);
    }
    if looks_like_gcp_instance(obj) {
        return finalize_single_item(parse_gcp_instance(obj)?).map(Some);
    }
    if looks_like_azure_cache(obj) {
        return finalize_single_item(parse_azure_cache(obj)?).map(Some);
    }
    if obj.get("CacheClusterId").is_some() {
        return finalize_single_item(parse_aws_cache_cluster(obj)?).map(Some);
    }
    if obj.get("ReplicationGroupId").is_some() {
        return finalize_single_item(parse_aws_replication_group(obj)?).map(Some);
    }
    if obj.get("ServerlessCacheName").is_some() {
        return finalize_single_item(parse_aws_serverless_cache(obj)?).map(Some);
    }

    Ok(None)
}

/// Detect and convert managed cloud CLI JSON output (AWS ElastiCache,
/// GCP Memorystore, Azure Cache for Redis) into `RedisServer` entries.
/// Returns `Ok(None)` when the input is not a recognized cloud payload so
/// callers fall through to Redis Insight, ARDM, Tiny RDM, and Zedis JSON.
pub(super) fn try_cloud_import(input: &str) -> Result<Option<Vec<RedisServer>>, ImportError> {
    let Ok(value) = serde_json::from_str::<Value>(input) else {
        return Ok(None);
    };
    match &value {
        Value::Array(items) => try_cloud_array(items),
        Value::Object(_) => try_cloud_object(&value),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aws_cache_clusters_imports_cluster_mode_and_node_endpoints() {
        let json = r#"{
            "CacheClusters": [
                {
                    "CacheClusterId": "prod-cluster",
                    "Engine": "redis",
                    "CacheClusterStatus": "available",
                    "TransitEncryptionEnabled": true,
                    "ConfigurationEndpoint": {
                        "Address": "prod-cluster.abc123.clustercfg.use1.cache.amazonaws.com",
                        "Port": 6379
                    }
                },
                {
                    "CacheClusterId": "dev-standalone",
                    "Engine": "valkey",
                    "CacheClusterStatus": "available",
                    "TransitEncryptionEnabled": false,
                    "CacheNodes": [
                        {
                            "CacheNodeId": "0001",
                            "Endpoint": {
                                "Address": "dev-standalone.abc123.0001.use1.cache.amazonaws.com",
                                "Port": 6380
                            }
                        }
                    ]
                },
                {
                    "CacheClusterId": "ignored-memcached",
                    "Engine": "memcached",
                    "CacheNodes": [
                        {
                            "CacheNodeId": "0001",
                            "Endpoint": {
                                "Address": "mc.abc123.0001.use1.cache.amazonaws.com",
                                "Port": 11211
                            }
                        }
                    ]
                }
            ]
        }"#;

        let servers = RedisServer::from_import_multi(json).expect("aws cache clusters");
        assert_eq!(servers.len(), 2);

        let cluster = &servers[0];
        assert_eq!(cluster.name, "prod-cluster");
        assert_eq!(cluster.host, "prod-cluster.abc123.clustercfg.use1.cache.amazonaws.com");
        assert_eq!(cluster.port, 6379);
        assert_eq!(cluster.tls, Some(true));
        assert_eq!(cluster.server_type, Some(SERVER_TYPE_CLUSTER));
        assert!(!cluster.id.is_empty());

        let node = &servers[1];
        assert_eq!(node.name, "dev-standalone");
        assert_eq!(node.host, "dev-standalone.abc123.0001.use1.cache.amazonaws.com");
        assert_eq!(node.port, 6380);
        assert!(node.tls.is_none());
        assert!(node.server_type.is_none());
        assert_ne!(cluster.id, node.id);
    }

    #[test]
    fn aws_replication_groups_handles_cluster_primary_and_reader_endpoints() {
        let json = r#"{
            "ReplicationGroups": [
                {
                    "ReplicationGroupId": "rg-clustered",
                    "Description": "Clustered production group",
                    "ClusterEnabled": true,
                    "TransitEncryptionEnabled": true,
                    "ConfigurationEndpoint": {
                        "Address": "clustercfg.rg-clustered.xyz.use1.cache.amazonaws.com",
                        "Port": 6379
                    }
                },
                {
                    "ReplicationGroupId": "rg-primary",
                    "Description": " ",
                    "ClusterEnabled": false,
                    "TransitEncryptionEnabled": true,
                    "NodeGroups": [
                        {
                            "NodeGroupId": "0001",
                            "PrimaryEndpoint": {
                                "Address": "master.rg-primary.xyz.use1.cache.amazonaws.com",
                                "Port": 6379
                            },
                            "ReaderEndpoint": {
                                "Address": "replica.rg-primary.xyz.use1.cache.amazonaws.com",
                                "Port": 6379
                            }
                        }
                    ]
                },
                {
                    "ReplicationGroupId": "rg-reader-only",
                    "TransitEncryptionEnabled": false,
                    "NodeGroups": [
                        {
                            "NodeGroupId": "0001",
                            "ReaderEndpoint": {
                                "Address": "replica.rg-reader.xyz.use1.cache.amazonaws.com",
                                "Port": 6381
                            }
                        }
                    ]
                }
            ]
        }"#;

        let servers = RedisServer::from_import_multi(json).expect("aws replication groups");
        assert_eq!(servers.len(), 3);

        assert_eq!(servers[0].name, "rg-clustered");
        assert_eq!(servers[0].host, "clustercfg.rg-clustered.xyz.use1.cache.amazonaws.com");
        assert_eq!(servers[0].port, 6379);
        assert_eq!(servers[0].tls, Some(true));
        assert_eq!(servers[0].server_type, Some(SERVER_TYPE_CLUSTER));
        assert_eq!(servers[0].description.as_deref(), Some("Clustered production group"));

        assert_eq!(servers[1].name, "rg-primary");
        assert_eq!(servers[1].host, "master.rg-primary.xyz.use1.cache.amazonaws.com");
        assert_eq!(servers[1].tls, Some(true));
        assert!(servers[1].server_type.is_none());
        assert!(servers[1].description.is_none());

        assert_eq!(servers[2].name, "rg-reader-only");
        assert_eq!(servers[2].host, "replica.rg-reader.xyz.use1.cache.amazonaws.com");
        assert_eq!(servers[2].port, 6381);
        assert!(servers[2].tls.is_none());
        assert!(servers[2].server_type.is_none());
    }

    #[test]
    fn aws_serverless_caches_enables_tls_by_default() {
        let json = r#"{
            "ServerlessCaches": [
                {
                    "ServerlessCacheName": "session-serverless",
                    "Description": "Serverless cache",
                    "Engine": "valkey",
                    "Endpoint": {
                        "Address": "session-serverless-abc123.serverless.use1.cache.amazonaws.com",
                        "Port": 6379
                    },
                    "ReaderEndpoint": {
                        "Address": "session-serverless-ro-abc123.serverless.use1.cache.amazonaws.com",
                        "Port": 6379
                    }
                }
            ]
        }"#;

        let servers = RedisServer::from_import_multi(json).expect("aws serverless caches");
        assert_eq!(servers.len(), 1);
        let s = &servers[0];
        assert_eq!(s.name, "session-serverless");
        assert_eq!(s.host, "session-serverless-abc123.serverless.use1.cache.amazonaws.com");
        assert_eq!(s.port, 6379);
        assert_eq!(s.tls, Some(true));
        assert_eq!(s.description.as_deref(), Some("Serverless cache"));
        assert!(s.server_type.is_none());
    }

    #[test]
    fn gcp_memorystore_instances_supports_array_and_wrapper_with_tls_modes() {
        let gcloud_array = r#"[
            {
                "name": "projects/acme-prod/locations/us-central1/instances/session-cache",
                "displayName": "Session Cache",
                "host": "10.128.0.5",
                "port": 6378,
                "transitEncryptionMode": "SERVER_AUTHENTICATION"
            },
            {
                "name": "projects/acme-dev/locations/us-east1/instances/dev-cache",
                "displayName": "   ",
                "host": "10.128.1.8",
                "port": 6379,
                "transitEncryptionMode": "DISABLED"
            }
        ]"#;

        let servers = RedisServer::from_import_multi(gcloud_array).expect("gcp instances array");
        assert_eq!(servers.len(), 2);

        assert_eq!(servers[0].name, "Session Cache");
        assert_eq!(servers[0].host, "10.128.0.5");
        assert_eq!(servers[0].port, 6378);
        assert_eq!(servers[0].tls, Some(true));
        assert!(servers[0].server_type.is_none());

        assert_eq!(servers[1].name, "dev-cache");
        assert_eq!(servers[1].host, "10.128.1.8");
        assert_eq!(servers[1].port, 6379);
        assert!(servers[1].tls.is_none());

        let rest_wrapped = r#"{
            "instances": [
                {
                    "host": "10.10.0.12",
                    "port": 6379,
                    "transitEncryptionMode": "SERVER_AUTHENTICATION"
                }
            ]
        }"#;
        let wrapped = RedisServer::from_import_multi(rest_wrapped).expect("gcp instances wrapper");
        assert_eq!(wrapped.len(), 1);
        assert_eq!(wrapped[0].name, "10.10.0.12");
        assert_eq!(wrapped[0].tls, Some(true));
    }

    #[test]
    fn gcp_memorystore_clusters_marks_cluster_type_and_tls() {
        let gcloud_clusters = r#"[
            {
                "name": "projects/acme-prod/locations/us-central1/clusters/prod-cluster",
                "transitEncryptionMode": "TRANSIT_ENCRYPTION_MODE_SERVER_AUTHENTICATION",
                "discoveryEndpoints": [
                    {
                        "address": "10.0.1.10",
                        "port": 6379
                    }
                ]
            }
        ]"#;

        let servers = RedisServer::from_import_multi(gcloud_clusters).expect("gcp clusters array");
        assert_eq!(servers.len(), 1);
        let s = &servers[0];
        assert_eq!(s.name, "prod-cluster");
        assert_eq!(s.host, "10.0.1.10");
        assert_eq!(s.port, 6379);
        assert_eq!(s.tls, Some(true));
        assert_eq!(s.server_type, Some(SERVER_TYPE_CLUSTER));

        let wrapped = r#"{
            "clusters": [
                {
                    "name": "projects/acme-dev/clusters/plain-cluster",
                    "transitEncryptionMode": "TRANSIT_ENCRYPTION_MODE_DISABLED",
                    "discoveryEndpoints": [
                        {
                            "address": "10.0.2.20",
                            "port": 6380
                        }
                    ]
                }
            ]
        }"#;
        let servers = RedisServer::from_import_multi(wrapped).expect("gcp clusters wrapper");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "plain-cluster");
        assert_eq!(servers[0].host, "10.0.2.20");
        assert_eq!(servers[0].port, 6380);
        assert!(servers[0].tls.is_none());
        assert_eq!(servers[0].server_type, Some(SERVER_TYPE_CLUSTER));
    }

    #[test]
    fn azure_cache_handles_ssl_non_ssl_enterprise_and_arm_wrapper() {
        let az_list = r#"[
            {
                "name": "prod-azure",
                "hostName": "prod-azure.redis.cache.windows.net",
                "port": 6379,
                "sslPort": 6380,
                "enableNonSslPort": false,
                "shardCount": 2
            },
            {
                "name": "dev-nonssl",
                "hostName": "dev-nonssl.redis.cache.windows.net",
                "port": 6379,
                "sslPort": 0,
                "enableNonSslPort": true
            },
            {
                "name": "ent-azure",
                "hostName": "ent-azure.eastus.redisenterprise.cache.azure.net",
                "port": 10000,
                "clusteringPolicy": "EnterpriseCluster"
            }
        ]"#;

        let servers = RedisServer::from_import_multi(az_list).expect("az redis list");
        assert_eq!(servers.len(), 3);

        assert_eq!(servers[0].name, "prod-azure");
        assert_eq!(servers[0].host, "prod-azure.redis.cache.windows.net");
        assert_eq!(servers[0].port, 6380);
        assert_eq!(servers[0].tls, Some(true));
        assert_eq!(servers[0].server_type, Some(SERVER_TYPE_CLUSTER));

        assert_eq!(servers[1].name, "dev-nonssl");
        assert_eq!(servers[1].host, "dev-nonssl.redis.cache.windows.net");
        assert_eq!(servers[1].port, 6379);
        assert!(servers[1].tls.is_none());
        assert!(servers[1].server_type.is_none());

        assert_eq!(servers[2].name, "ent-azure");
        assert_eq!(servers[2].host, "ent-azure.eastus.redisenterprise.cache.azure.net");
        assert_eq!(servers[2].port, 10000);
        assert_eq!(servers[2].tls, Some(true));
        assert_eq!(servers[2].server_type, Some(SERVER_TYPE_CLUSTER));

        let arm_wrapped = r#"{
            "value": [
                {
                    "name": "arm-cache",
                    "type": "Microsoft.Cache/Redis",
                    "properties": {
                        "hostName": "arm-cache.redis.cache.windows.net",
                        "port": 6379,
                        "sslPort": 6380,
                        "enableNonSslPort": true,
                        "shardCount": 0
                    }
                },
                {
                    "name": "arm-oss-cluster",
                    "hostName": "arm-oss.eastus.redisenterprise.cache.azure.net",
                    "port": 10000,
                    "clusteringPolicy": "OSSCluster"
                },
                {
                    "name": "arm-nocluster",
                    "hostName": "arm-nocluster.eastus.redisenterprise.cache.azure.net",
                    "port": 10000,
                    "clusteringPolicy": "NoCluster"
                },
                {
                    "name": "std-default-ssl",
                    "hostName": "std-default.redis.cache.windows.net",
                    "port": 6379,
                    "enableNonSslPort": false
                }
            ]
        }"#;
        let arm_servers = RedisServer::from_import_multi(arm_wrapped).expect("arm value wrapper");
        assert_eq!(arm_servers.len(), 4);
        assert_eq!(arm_servers[0].name, "arm-cache");
        assert_eq!(arm_servers[0].host, "arm-cache.redis.cache.windows.net");
        assert_eq!(arm_servers[0].port, 6380);
        assert_eq!(arm_servers[0].tls, Some(true));
        assert!(arm_servers[0].server_type.is_none());

        assert_eq!(arm_servers[1].port, 10000);
        assert_eq!(arm_servers[1].tls, Some(true));
        assert_eq!(arm_servers[1].server_type, Some(SERVER_TYPE_CLUSTER));

        assert_eq!(arm_servers[2].port, 10000);
        assert_eq!(arm_servers[2].tls, Some(true));
        assert!(arm_servers[2].server_type.is_none());

        assert_eq!(arm_servers[3].port, 6380);
        assert_eq!(arm_servers[3].tls, Some(true));
        assert!(arm_servers[3].server_type.is_none());
    }

    #[test]
    fn single_cloud_objects_and_non_ssl_defaults_import_cleanly() {
        let gcp_single = r#"{
            "name": "projects/p/locations/us-west1/instances/single-inst",
            "host": "10.0.0.9",
            "port": 6379
        }"#;
        let servers = RedisServer::from_import_multi(gcp_single).expect("gcp single");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "single-inst");
        assert_eq!(servers[0].host, "10.0.0.9");
        assert!(servers[0].tls.is_none());

        let az_single = r#"{
            "name": "custom-az",
            "hostName": "custom.internal",
            "enableNonSslPort": true
        }"#;
        let servers = RedisServer::from_import_multi(az_single).expect("azure single non-ssl");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "custom-az");
        assert_eq!(servers[0].port, 6379);
        assert!(servers[0].tls.is_none());
    }

    #[test]
    fn empty_cloud_lists_and_missing_or_invalid_endpoints_return_expected_errors() {
        for empty_envelope in [
            r#"{"CacheClusters": []}"#,
            r#"{"ReplicationGroups": []}"#,
            r#"{"ServerlessCaches": []}"#,
            r#"{"instances": []}"#,
            r#"{"clusters": []}"#,
            r#"{"value": []}"#,
        ] {
            let err = RedisServer::from_import_multi(empty_envelope).expect_err("empty cloud list must fail");
            assert_eq!(err, ImportError::EmptyRedisInsight, "{empty_envelope}");
        }

        for missing_endpoint in [
            r#"{"CacheClusters": [{"CacheClusterId": "creating-cluster", "CacheClusterStatus": "creating"}]}"#,
            r#"{"ReplicationGroups": [{"ReplicationGroupId": "creating-rg"}]}"#,
            r#"{"ServerlessCaches": [{"ServerlessCacheName": "creating-sl"}]}"#,
            r#"{"instances": [{"name": "projects/p/locations/l/instances/creating", "state": "CREATING"}]}"#,
            r#"{"clusters": [{"name": "projects/p/locations/l/clusters/creating", "discoveryEndpoints": []}]}"#,
            r#"[{"name": "az-creating", "hostName": "", "sslPort": 6380}]"#,
        ] {
            let err = RedisServer::from_import_multi(missing_endpoint).expect_err("missing endpoint must fail");
            assert_eq!(err, ImportError::MissingHost, "{missing_endpoint}");
        }

        for bad_port in [
            r#"{"CacheClusters": [{"CacheClusterId": "c", "ConfigurationEndpoint": {"Address": "h", "Port": 0}}]}"#,
            r#"{"instances": [{"name": "projects/p/locations/l/instances/c", "host": "10.0.0.1", "port": 70000}]}"#,
            r#"{"clusters": [{"name": "projects/p/clusters/c", "discoveryEndpoints": [{"address": "10.0.0.1", "port": 0}]}]}"#,
            r#"[{"name": "az", "hostName": "az.redis.cache.windows.net", "sslPort": 0, "enableNonSslPort": false}]"#,
            r#"[{"name": "az", "hostName": "az.redis.cache.windows.net", "port": 0, "enableNonSslPort": true}]"#,
        ] {
            let err = RedisServer::from_import_multi(bad_port).expect_err("invalid port must fail");
            assert_eq!(err, ImportError::InvalidPort, "{bad_port}");
        }
    }

    #[test]
    fn does_not_interfere_with_zedis_redis_insight_ardm_or_tinyrdm_imports() {
        let zedis_single = r#"{"id": "old", "name": "local", "host": "127.0.0.1", "port": 6379}"#;
        let imported = RedisServer::from_import_multi(zedis_single).expect("zedis single");
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].name, "local");
        assert_eq!(imported[0].host, "127.0.0.1");

        let zedis_array = r#"[{"id": "", "name": "a", "host": "10.0.0.1", "port": 6379}]"#;
        let imported_arr = RedisServer::from_import_multi(zedis_array).expect("zedis array");
        assert_eq!(imported_arr.len(), 1);
        assert_eq!(imported_arr[0].name, "a");

        let ri = r#"[{"host": "127.0.0.1", "port": 6379, "name": "ri", "connectionType": "STANDALONE"}]"#;
        let imported_ri = RedisServer::from_import_multi(ri).expect("redis insight");
        assert_eq!(imported_ri.len(), 1);
        assert_eq!(imported_ri[0].name, "ri");

        let ardm = r#"{"connections": [{"name": "ardm", "host": "10.0.0.2", "port": 6379}]}"#;
        let imported_ardm = RedisServer::from_import_multi(ardm).expect("ardm");
        assert_eq!(imported_ardm.len(), 1);
        assert_eq!(imported_ardm[0].name, "ardm");

        let tinyrdm = "- name: tiny\n  addr: 10.0.0.3\n  port: 6379\n";
        let imported_tiny = RedisServer::from_import_multi(tinyrdm).expect("tiny rdm");
        assert_eq!(imported_tiny.len(), 1);
        assert_eq!(imported_tiny[0].name, "tiny");

        // Directly verify cloud detector returns Ok(None) for non-cloud payloads.
        assert_eq!(try_cloud_import(zedis_single).expect("ok"), None);
        assert_eq!(try_cloud_import(zedis_array).expect("ok"), None);
        assert_eq!(try_cloud_import(ri).expect("ok"), None);
        assert_eq!(try_cloud_import(ardm).expect("ok"), None);
        assert_eq!(try_cloud_import(tinyrdm).expect("ok"), None);
        assert_eq!(try_cloud_import("redis://127.0.0.1:6379").expect("ok"), None);
        assert_eq!(
            try_cloud_import(r#"{"value": [{"name": "vm1", "type": "Microsoft.Compute/virtualMachines"}]}"#)
                .expect("ok"),
            None
        );
    }
}
