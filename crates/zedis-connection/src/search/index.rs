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

//! Index lifecycle and inspection commands (`FT._LIST`, `FT.INFO`, `FT.CREATE`,
//! `FT.ALTER`, `FT.DROPINDEX`).

#[cfg(target_family = "wasm")]
use crate::bridge::BridgeQuery as _;
use crate::error::Error;
use crate::reply;
use crate::server_db::ServerDb;
use redis::{Cmd, RedisResult, Value, cmd};
use std::collections::HashSet;

use super::Result;
use super::parse::parse_info;
use super::types::{CreateFieldSpec, CreateIndexOptions, IndexInfo, IndexListing};

/// Drop an existing index. `delete_documents` controls the destructive
/// `DD` suffix — `true` removes the indexed documents from Redis along
/// with the index definition, `false` (the safer default) only removes
/// the index leaving raw key data intact.
///
/// valkey-search has no `DD`: it answers "wrong number of arguments" and
/// drops nothing, which is said in those words rather than the server's,
/// so the person can untick the option and drop the index alone.
pub async fn ft_dropindex(at: &ServerDb, index: &str, delete_documents: bool) -> Result<()> {
    let conn = &mut at.connection().await?;
    let mut c = cmd("FT.DROPINDEX");
    c.arg(index);
    if delete_documents {
        c.arg("DD");
    }
    match c.query_async::<()>(conn).await {
        Ok(()) => Ok(()),
        Err(e) if delete_documents && e.to_string().contains("wrong number of arguments") => Err(Error::Invalid {
            message:
                "this server's FT.DROPINDEX cannot delete the documents with the index (valkey-search has no DD); \
                      nothing was dropped — drop the index without its documents"
                    .to_string(),
        }),
        Err(e) => Err(e.into()),
    }
}

/// Add a new attribute to an existing index via `FT.ALTER`. RediSearch
/// only supports *adding* fields — type changes and removals require a
/// drop + recreate cycle. Existing documents are re-scanned and
/// back-indexed against the new field, which is typically fast but
/// blocks proportional to dataset size; the indexer runs in the
/// background after the command returns.
pub async fn ft_alter_add(at: &ServerDb, index: &str, field: &CreateFieldSpec) -> Result<()> {
    let conn = &mut at.connection().await?;
    let mut c = cmd("FT.ALTER");
    c.arg(index).arg("SCHEMA").arg("ADD");
    push_field_options(&mut c, field);
    let _: () = c.query_async(conn).await?;
    Ok(())
}

/// A field's name, type and options, in the order RediSearch parses them:
/// `NOSTEM` belongs to the TEXT options that follow the type, and the
/// generic `SORTABLE` / `NOINDEX` come after. `… TEXT SORTABLE NOSTEM` read
/// `NOSTEM` as the next field's name, and the index was refused ("Field
/// `NOSTEM` does not have a type").
pub(super) fn push_field_options(c: &mut Cmd, field: &CreateFieldSpec) {
    c.arg(field.name.as_str()).arg(field.field_type.as_str());
    if field.no_stem {
        c.arg("NOSTEM");
    }
    if field.sortable {
        c.arg("SORTABLE");
    }
    if field.no_index {
        c.arg("NOINDEX");
    }
}

pub async fn ft_create(at: &ServerDb, opts: &CreateIndexOptions) -> Result<()> {
    let conn = &mut at.connection().await?;
    let mut c = cmd("FT.CREATE");
    c.arg(opts.index.as_str());
    c.arg("ON").arg(if opts.on_json { "JSON" } else { "HASH" });
    if !opts.prefixes.is_empty() {
        c.arg("PREFIX").arg(opts.prefixes.len());
        for p in &opts.prefixes {
            c.arg(p.as_str());
        }
    }
    c.arg("SCHEMA");
    for f in &opts.fields {
        // For JSON-backed indexes the identifier uses JSONPath form, but
        // the form lets users type either `$.title` or `title`; pass it
        // through verbatim. AS-aliases aren't surfaced here yet.
        // NOSTEM is only meaningful for TEXT; the form gates it.
        push_field_options(&mut c, f);
    }
    let _: () = c.query_async(conn).await?;
    Ok(())
}

pub async fn ft_list(at: &ServerDb) -> Result<IndexListing> {
    let conn = &mut at.connection().await?;
    let res: RedisResult<Vec<String>> = cmd("FT._LIST").query_async(conn).await;
    match res {
        Ok(names) => {
            // On a cluster every master answers with the index list (an
            // index lives on all of them) and the replies are joined: one
            // name per master. Each once, in the order first seen.
            let mut seen = HashSet::new();
            Ok(IndexListing {
                names: names.into_iter().filter(|name| seen.insert(name.clone())).collect(),
                unsupported: false,
            })
        }
        Err(e) if reply::is_unsupported(&e) => Ok(IndexListing {
            unsupported: true,
            ..Default::default()
        }),
        Err(e) => Err(e.into()),
    }
}

pub async fn ft_info(at: &ServerDb, index: &str) -> Result<IndexInfo> {
    let conn = &mut at.connection().await?;
    let value: Value = cmd("FT.INFO").arg(index).query_async(conn).await?;
    parse_info(&value).ok_or_else(|| Error::Invalid {
        message: format!("FT.INFO {index} returned unexpected shape"),
    })
}
