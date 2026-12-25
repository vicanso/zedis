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

//! Reaching every master: a command or a pipeline per master, and the bulk
//! deletes and TTLs whose keys may sit on any node.

use super::*;
use crate::keyspace::TtlTarget;
use crate::reply::cluster_key_slot_bytes;
use rand::RngExt;
use std::collections::HashMap;

fn sample_per_key_ttls(count: usize, range: Option<(u64, u64)>) -> Vec<i64> {
    let Some((min, max)) = range else {
        return vec![-1; count];
    };
    if min == max {
        return vec![i64::try_from(min).unwrap_or(i64::MAX); count];
    }
    let mut rng = rand::rng();
    (0..count)
        .map(|_| i64::try_from(rng.random_range(min..=max)).unwrap_or(i64::MAX))
        .collect()
}

/// A display-only stand-in for a master the bridge answered for.
///
/// Callers of the fan-out read `host` and `port` to label a row and nothing
/// else (`stat.rs`, `server_info.rs`), so a bridge node needs no more than
/// that — and must carry no less *and no more*: the real entry holds
/// credentials, which stay on the bridge.
fn node_label_server(label: &str) -> RedisServer {
    let (host, port) = split_label(label);
    RedisServer {
        name: label.to_string(),
        host: host.to_string(),
        port,
        ..Default::default()
    }
}

impl RedisClient {
    /// Owning master index (`0..self.master_nodes.len()`) for `slot` when slot
    /// ownership is known and `slot` is not mid-migration.
    fn master_for_slot(&self, slot: u16) -> Option<usize> {
        self.master_nodes.iter().position(|node| {
            node.slots.iter().any(|&(start, end)| start <= slot && slot <= end)
                && !node.migrations.iter().any(|m| m.slot == slot)
        })
    }

    /// The verb bulk deletes send: `UNLINK` frees the value off the main
    /// thread but only exists from Redis 4.0 ([`floors::UNLINK`]); before
    /// that — the Windows 3.0 port a user still runs — it is `DEL`, which
    /// every server has. An unparsed version fails the floor and also
    /// lands on `DEL`, the safe side.
    fn delete_verb(&self) -> &'static str {
        if self.supports(floors::UNLINK) { "UNLINK" } else { "DEL" }
    }

    /// Unlinks keys on all master nodes concurrently (`DEL` before Redis 4.0,
    /// see [`Self::delete_verb`]).
    /// # Arguments
    /// * `keys_per_node` - A vector of vectors of keys, one for each master node.
    /// # Returns
    /// * `Result<(), Error>` - The result of the operation.
    ///
    pub async fn unlike_keys(&self, keys_per_node: Vec<Vec<String>>) -> Result<(), Error> {
        let verb = self.delete_verb();
        let master_addrs: Vec<_> = self.master_nodes.iter().map(|item| item.server.clone()).collect();
        let mut pipes: Vec<Option<redis::Pipeline>> = vec![None; master_addrs.len()];
        for (index, keys) in keys_per_node.iter().enumerate() {
            if keys.is_empty() {
                continue;
            }
            let mut pipe = redis::pipe();
            for key in keys {
                pipe.cmd(verb).arg(key.as_str());
            }
            pipes[index] = Some(pipe);
        }
        self.query_async_masters_pipelines(pipes).await?;
        Ok(())
    }

    /// Unlinks keys that may be distributed across different nodes (`DEL`
    /// before Redis 4.0, see [`Self::delete_verb`]).
    pub async fn unlike_keys_scattered(&self, keys: Vec<String>) -> Result<(), Error> {
        if keys.is_empty() {
            return Ok(());
        }
        let verb = self.delete_verb();
        if !self.is_cluster() {
            let mut conn = self.connection();
            let mut pipe = redis::pipe();
            for key in &keys {
                pipe.cmd(verb).arg(key.as_str());
            }
            let _: () = pipe.query_async(&mut conn).await?;
            return Ok(());
        }
        let conn = self.connection();
        for chunk in keys.chunks(1000) {
            let futures = chunk.iter().map(|key| {
                let mut conn_clone = conn.clone();
                async move {
                    let _: () = cmd(verb).arg(key.as_str()).query_async(&mut conn_clone).await?;
                    Ok::<(), Error>(())
                }
            });
            let _: Vec<()> = try_join_all(futures).await?;
        }
        Ok(())
    }

    /// Apply `EXPIRE` (`ttl_secs = Some`) or `PERSIST` (`None`) to many keys,
    /// cluster-safe. Mirrors [`Self::unlike_keys_scattered`]: one pipeline on a
    /// standalone, per-key concurrent commands (chunked) on a cluster so no
    /// cross-slot pipeline is ever built. `condition` adds an `EXPIRE` option
    /// word (Redis 7.0+ — the caller gates on the version; ignored for
    /// `PERSIST`).
    ///
    /// Returns one flag per key, in the caller's order: whether the server
    /// changed that key (0 = missing, rejected by `condition`, or already
    /// persistent).
    pub async fn set_ttl_keys_scattered(
        &self,
        keys: Vec<String>,
        ttl_secs: Option<u64>,
        condition: Option<ExpireCondition>,
    ) -> Result<Vec<bool>, Error> {
        let target = match ttl_secs {
            Some(secs) => TtlTarget::Seconds { min: secs, max: secs },
            None => TtlTarget::Persist,
        };
        let outcomes = self.set_ttl_keys_target_scattered(keys, target, condition).await?;
        Ok(outcomes.into_iter().map(|o| o.is_some()).collect())
    }

    /// Jitter-capable variant of [`Self::set_ttl_keys_scattered`]: samples a
    /// per-key TTL in `[min, max]` before sending, returning `Some(applied_ttl)`
    /// (`-1` for `Persist`) when the server modified the key and `None` when
    /// skipped or missing.
    pub async fn set_ttl_keys_target_scattered(
        &self,
        keys: Vec<String>,
        target: TtlTarget,
        condition: Option<ExpireCondition>,
    ) -> Result<Vec<Option<i64>>, Error> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let validated_range = match target {
            TtlTarget::Persist => None,
            TtlTarget::Seconds { min, max } => {
                let min = expire_seconds(min)?;
                if max < min {
                    return Err(Error::Invalid {
                        message: "max TTL must be >= min TTL".to_string(),
                    });
                }
                Some((min, max))
            }
        };
        let per_key_ttl = sample_per_key_ttls(keys.len(), validated_range);
        let build = move |key: &str, ttl: i64| {
            let mut c = if ttl >= 0 {
                let mut c = cmd("EXPIRE");
                c.arg(key).arg(ttl);
                c
            } else {
                let mut c = cmd("PERSIST");
                c.arg(key);
                c
            };
            if ttl >= 0
                && let Some(condition) = condition
            {
                c.arg(condition.word());
            }
            c
        };
        if !self.is_cluster() {
            let mut conn = self.connection();
            let mut pipe = redis::pipe();
            for (key, &ttl) in keys.iter().zip(&per_key_ttl) {
                pipe.add_command(build(key, ttl));
            }
            let replies: Vec<i64> = pipe.query_async(&mut conn).await?;
            return Ok(replies
                .into_iter()
                .zip(per_key_ttl)
                .map(|(reply, ttl)| (reply == 1).then_some(ttl))
                .collect());
        }
        let conn = self.connection();
        let mut applied = Vec::with_capacity(keys.len());
        for chunk in keys.chunks(1000).zip(per_key_ttl.chunks(1000)) {
            let futures = chunk.0.iter().zip(chunk.1).map(|(key, &ttl)| {
                let mut conn_clone = conn.clone();
                let c = build(key, ttl);
                async move {
                    let reply: i64 = c.query_async(&mut conn_clone).await?;
                    Ok::<Option<i64>, Error>((reply == 1).then_some(ttl))
                }
            });
            let flags: Vec<Option<i64>> = try_join_all(futures).await?;
            applied.extend(flags);
        }
        Ok(applied)
    }

    /// Run one small pipeline per key — `per_key(key)` builds it, and every
    /// command in it names that one key — and answer each key's replies, in
    /// the keys' order.
    ///
    /// A chunk of keys spans hash slots, and redis-rs refuses a cluster
    /// pipeline that does (`CrossSlot`; a multi-key `EXISTS` is sent to a
    /// random node and `MOVED` back until the retries run out). Each key's
    /// own pipeline stays in its slot and is routed there. So: one pipeline
    /// for the whole batch on a standalone, the per-key pipelines at once —
    /// 1000 at a time, as [`Self::set_ttl_keys_scattered`] does — on a
    /// cluster.
    pub async fn pipeline_per_key<K: AsRef<[u8]>>(
        &self,
        keys: &[K],
        per_key: impl Fn(&[u8]) -> Pipeline,
    ) -> Result<Vec<Vec<Value>>, Error> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let pipelines: Vec<Pipeline> = keys.iter().map(|key| per_key(key.as_ref())).collect();
        if !self.is_cluster() {
            let mut batch = redis::pipe();
            for pipeline in &pipelines {
                for command in pipeline.cmd_iter() {
                    batch.add_command(command.clone());
                }
            }
            let mut conn = self.connection();
            let replies: Vec<Value> = batch.query_async(&mut conn).await?;
            let mut replies = replies.into_iter();
            return Ok(pipelines
                .iter()
                .map(|pipeline| replies.by_ref().take(pipeline.len()).collect())
                .collect());
        }

        // Fast path on Redis Cluster: group per-key pipelines by CRC16 hash
        // slot into one pipeline per owning master (`1` parallel RTT across
        // masters, and `1` `/v1/exec` call on Web instead of `N` individual
        // requests). Falls back seamlessly to `ClusterConnection` per-key
        // routing if any slot is mid-migration or returns a server error/redirect.
        let master_count = self.master_nodes.len();
        if master_count > 0 {
            let mut master_pipes: Vec<Option<Pipeline>> = vec![None; master_count];
            let mut master_key_indices: Vec<Vec<(usize, usize)>> = vec![Vec::new(); master_count];
            let mut all_mapped = true;

            for (key_idx, (key, pipeline)) in keys.iter().zip(pipelines.iter()).enumerate() {
                let slot = cluster_key_slot_bytes(key.as_ref());
                let Some(m) = self.master_for_slot(slot) else {
                    all_mapped = false;
                    break;
                };
                let target = master_pipes[m].get_or_insert_with(redis::pipe);
                for command in pipeline.cmd_iter() {
                    target.add_command(command.clone());
                }
                master_key_indices[m].push((key_idx, pipeline.len()));
            }

            if all_mapped && let Ok(master_replies) = self.query_async_masters_pipelines(master_pipes).await {
                let mut grouped_answers: Vec<Option<Vec<Value>>> = vec![None; pipelines.len()];
                let mut clean = true;
                for (m, key_entries) in master_key_indices.iter().enumerate() {
                    if key_entries.is_empty() {
                        continue;
                    }
                    let expected_total: usize = key_entries.iter().map(|&(_, len)| len).sum();
                    let Some(Some(flat)) = master_replies.get(m) else {
                        clean = false;
                        break;
                    };
                    if flat.len() != expected_total || flat.iter().any(|v| matches!(v, Value::ServerError(_))) {
                        clean = false;
                        break;
                    }
                    let mut cursor = 0usize;
                    for &(key_idx, len) in key_entries {
                        grouped_answers[key_idx] = Some(flat[cursor..cursor + len].to_vec());
                        cursor += len;
                    }
                }
                if clean {
                    return Ok(grouped_answers.into_iter().map(|opt| opt.unwrap_or_default()).collect());
                }
            }
        }

        let conn = self.connection();
        let mut answers = Vec::with_capacity(pipelines.len());
        for chunk in pipelines.chunks(1000) {
            let futures = chunk.iter().map(|pipeline| {
                let mut conn = conn.clone();
                async move {
                    let replies: Vec<Value> = pipeline.query_async(&mut conn).await?;
                    Ok::<Vec<Value>, Error>(replies)
                }
            });
            answers.extend(try_join_all(futures).await?);
        }
        Ok(answers)
    }

    /// Executes commands on all master nodes concurrently.
    /// # Arguments
    /// * `cmds` - A vector of commands to execute.
    /// # Returns
    /// * `Vec<T>` - A vector of results from the commands.
    pub async fn query_async_masters<T: FromRedisValue>(&self, cmds: Vec<Cmd>) -> Result<(Vec<RedisServer>, Vec<T>)> {
        if cmds.is_empty() {
            return Err(Error::Invalid {
                message: "Commands are empty".to_string(),
            });
        }
        // Through the bridge the fan-out happens on the far side: this code
        // runs in the browser under the web build, where there is no socket
        // to dial a master with, and handing the browser connectable node
        // addresses is exactly what the bridge exists to avoid (ADR 9).
        if let Some(conn) = self.connection.as_bridge() {
            let packed: Vec<Vec<u8>> = cmds.iter().map(|cmd| cmd.get_packed_command()).collect();
            let (labels, values) = conn
                .fanout_masters(packed)
                .await
                .map_err(|e| Error::Invalid { message: e.to_string() })?;
            let servers = labels.iter().map(|label| node_label_server(label)).collect();
            let typed = values
                .into_iter()
                .map(|value| {
                    T::from_redis_value(value).map_err(|e| Error::Invalid {
                        message: format!("a fan-out reply could not be read: {e}"),
                    })
                })
                .collect::<Result<Vec<T>>>()?;
            return Ok((servers, typed));
        }
        // The browser has no other kind of connection, so the branch above is
        // the whole function there; dialling each master is native work.
        #[cfg(not(target_family = "wasm"))]
        {
            let addrs: Vec<_> = self.master_nodes.iter().map(|item| item.server.clone()).collect();
            // Non-empty, checked above: the first command is what pads
            // the masters no explicit command was given for.
            let mut new_cmds = vec![Some(cmds[0].clone()); addrs.len()];
            for (index, cmd) in cmds.iter().enumerate() {
                new_cmds[index] = Some(cmd.clone());
            }
            let values = query_async_masters(&addrs, self.db, new_cmds).await?;
            let values: Vec<T> = values.into_iter().flatten().collect();
            Ok((addrs, values))
        }
        #[cfg(target_family = "wasm")]
        unreachable!("a bridge connection is the only kind the browser has")
    }

    /// Executes commands on all master nodes concurrently.
    /// # Arguments
    /// * `cmds` - A vector of commands to execute.
    /// # Returns
    /// * `Vec<Option<T>>` - A vector of results from the commands.
    pub async fn query_async_masters_with_option<T: FromRedisValue>(
        &self,
        cmds: Vec<Option<Cmd>>,
    ) -> Result<Vec<Option<T>>> {
        let addrs: Vec<_> = self.master_nodes.iter().map(|item| item.server.clone()).collect();
        // Through the bridge, every entry names the node it is for. Both
        // callers are strictly positional — `cluster_slot_stats` labels reply
        // `i` with node `i`, and `scan` carries one cursor per node — so an
        // index that meant a different node on the far side would attribute
        // rows to the wrong master, or resume a scan from another node's
        // cursor and silently return the wrong keys. Matching by label makes
        // a topology that moved between the two discoveries show up as a
        // missing reply instead.
        if let Some(conn) = self.connection.as_bridge() {
            let mut wanted = Vec::new();
            let mut packed = Vec::new();
            for (server, cmd) in addrs.iter().zip(cmds.iter()) {
                if let Some(cmd) = cmd {
                    wanted.push(format!("{}:{}", server.host, server.port));
                    packed.push(cmd.get_packed_command());
                }
            }
            if packed.is_empty() {
                return Ok((0..addrs.len()).map(|_| None).collect());
            }
            let (labels, values) = conn
                .fanout_nodes(packed, wanted)
                .await
                .map_err(|e| Error::Invalid { message: e.to_string() })?;
            let mut answers: Vec<Option<T>> = (0..addrs.len()).map(|_| None).collect();
            for (label, value) in labels.iter().zip(values) {
                let Some(index) = addrs
                    .iter()
                    .position(|server| format!("{}:{}", server.host, server.port) == *label)
                else {
                    // A master this caller does not know about: the topology
                    // moved. Dropping it is right — there is no slot to put it
                    // in without guessing.
                    continue;
                };
                answers[index] = Some(T::from_redis_value(value).map_err(|e| Error::Invalid {
                    message: format!("a fan-out reply could not be read: {e}"),
                })?);
            }
            return Ok(answers);
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let values = query_async_masters(&addrs, self.db, cmds).await?;
            Ok(values)
        }
        #[cfg(target_family = "wasm")]
        unreachable!("a bridge connection is the only kind the browser has")
    }

    /// Run one *batch* per master: `pipes[i]` is for `master_nodes[i]`, and a
    /// `None` means that master is not asked anything this round.
    ///
    /// Six callers want this shape — the key-tree scan's `TYPE`/`TTL` round,
    /// the memory sample, the value search, the bulk unlink and two collection
    /// readers — and every one of them is a *pipeline per node*, not a
    /// pipeline. It cannot be flattened into one: redis-rs refuses a cluster
    /// pipeline whose commands span slots (`route_for_pipeline` answers
    /// `CrossSlot`), and a page of scanned keys is exactly that.
    ///
    /// Through the bridge the batches are flattened onto the wire — one label
    /// per command, repeated — and regrouped by label on the way back. That is
    /// the same rule the single-command fan-out follows, and for the same
    /// reason: the two sides discover the topology separately, so position is
    /// not a promise but a label is (ADR 9).
    pub async fn query_async_masters_pipelines(&self, pipes: Vec<Option<Pipeline>>) -> Result<Vec<Option<Vec<Value>>>> {
        let addrs: Vec<_> = self.master_nodes.iter().map(|item| item.server.clone()).collect();
        if let Some(conn) = self.connection.as_bridge() {
            let mut labels = Vec::new();
            let mut packed = Vec::new();
            let mut index_by_label = HashMap::with_capacity(addrs.len());
            for (idx, (server, pipe)) in addrs.iter().zip(pipes.iter()).enumerate() {
                let label = format!("{}:{}", server.host, server.port);
                index_by_label.entry(label.clone()).or_insert(idx);
                let Some(pipe) = pipe else { continue };
                for cmd in pipe.cmd_iter() {
                    packed.push(cmd.get_packed_command());
                    labels.push(label.clone());
                }
            }
            if packed.is_empty() {
                return Ok((0..addrs.len()).map(|_| None).collect());
            }
            let (reply_labels, values) = conn
                .fanout_nodes(packed, labels)
                .await
                .map_err(|e| Error::Invalid { message: e.to_string() })?;
            let mut answers: Vec<Option<Vec<Value>>> = (0..addrs.len()).map(|_| None).collect();
            for (label, value) in reply_labels.iter().zip(values) {
                let Some(&index) = index_by_label.get(label.as_str()) else {
                    // A master this caller has never heard of: the topology
                    // moved between the two discoveries. Dropped rather than
                    // guessed at, so the caller sees a missing batch.
                    continue;
                };
                answers[index].get_or_insert_with(Vec::new).push(value);
            }
            return Ok(answers);
        }
        #[cfg(not(target_family = "wasm"))]
        {
            query_async_masters_pipeline(addrs, self.db, pipes).await
        }
        #[cfg(target_family = "wasm")]
        unreachable!("a bridge connection is the only kind the browser has")
    }
}
