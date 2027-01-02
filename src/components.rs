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

mod key_type_badge;
mod kv_delegate;
mod kv_projection;
mod kv_types;

pub use key_type_badge::KeyTypeBadge;
#[cfg(test)]
pub(crate) use kv_delegate::CLIENT_FILTER_AUTO_LOAD_CAP;
pub use kv_delegate::{KvEmptyState, KvRowAction, KvRowMenu, ZedisKvDelegate};
pub use kv_projection::{
    CollectionProjection, HASH_TTL_COL_IX, PRIMARY_COL_IX, hash_columns, single_value_columns, stream_columns,
    zset_columns,
};
#[cfg(test)]
pub(crate) use kv_projection::{STREAM_ENTRY_ID_WIDTH, STREAM_TRAILING_PAYLOAD_WEIGHT};
pub use kv_types::{KvTableColumn, KvTableColumnType, KvTableMode, KvTableSpec, select_offset, with_leading_columns};
