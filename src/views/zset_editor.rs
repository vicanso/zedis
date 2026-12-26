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

//! Redis ZSET (Sorted Set) table configuration and `ZMPOP` dialog.

mod zmpop_dialog;

use crate::{components::zset_columns, states::ZedisServerState, views::ZedisKvTable};
use gpui::{App, Entity, Window, prelude::*};
pub(crate) use zmpop_dialog::open_zmpop_dialog;

/// Creates a [`ZedisKvTable`] configured for a Redis ZSET key.
pub fn new_zset_kv_table(
    server_state: Entity<ZedisServerState>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ZedisKvTable> {
    cx.new(|cx| ZedisKvTable::new(zset_columns(cx), server_state, window, cx))
}
