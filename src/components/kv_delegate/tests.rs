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

use super::{
    CELL_FORMAT_CHIP_ID, CollectionProjection, DataFormat, HEADER_FORMAT_CHIP_ID, KvTableColumn, ZedisKvDelegate,
    compute_uniform_formats, default_projection_cols,
};
use crate::components::{HASH_TTL_COL_IX, with_leading_columns};
use crate::states::{KeyType, KvElement, RedisHashValue, RedisStreamValue, RedisValue, RedisValueData};
use crate::test_support::init_ui;
use gpui::{AnyWindowHandle, AppContext, Context, Entity, Render, TestAppContext, Window, div, prelude::*, px, size};
use gpui_kit::component::{
    Root, Sizable,
    table::{DataTable, TableState},
};
use gpui_kit::test::TestWindowExt;
use std::collections::HashMap;
use std::sync::Arc;

struct TableHost {
    table_state: Entity<TableState<ZedisKvDelegate>>,
}

impl Render for TableHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(DataTable::new(&self.table_state).small())
    }
}

fn msgpack_element(value: serde_json::Value) -> KvElement {
    KvElement::from_raw(rmp_serde::to_vec(&value).expect("serialize msgpack"))
}

fn hash_projection(rows: Vec<(KvElement, KvElement)>) -> CollectionProjection {
    let size = rows.len();
    CollectionProjection::new(
        RedisValue {
            key_type: KeyType::Hash,
            data: Some(RedisValueData::Hash(Arc::new(RedisHashValue::from_loaded(
                rows, size, true,
            )))),
            ..Default::default()
        },
        false,
    )
}

fn hash_columns(selectable: bool) -> Vec<KvTableColumn> {
    with_leading_columns(
        vec![
            KvTableColumn::new("Field", Some(160.)),
            KvTableColumn::new("Value", Some(320.)),
            KvTableColumn::new("TTL", Some(90.)),
        ],
        selectable,
    )
}

fn open_table_window(
    cx: &mut TestAppContext,
    selectable: bool,
    rows: Vec<(KvElement, KvElement)>,
) -> (AnyWindowHandle, Entity<TableState<ZedisKvDelegate>>) {
    init_ui(cx);
    let mut table_state_slot = None;
    let handle = cx.open_window(size(px(900.), px(500.)), |window, cx| {
        let delegate = ZedisKvDelegate::new(hash_columns(selectable), Arc::new(hash_projection(rows)), window, cx);
        let table_state = cx.new(|cx| TableState::new(delegate, window, cx));
        table_state_slot = Some(table_state.clone());
        let host = cx.new(|_| TableHost { table_state });
        Root::new(host, window, cx)
    });
    (handle.into(), table_state_slot.expect("table state should initialize"))
}

#[test]
fn compute_uniform_formats_covers_homogeneous_mixed_text_empty_and_derived_columns() {
    let cols_with_select = hash_columns(true);
    let cols_without_select = hash_columns(false);

    let homogeneous = hash_projection(vec![
        (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
        (KvElement::from_text("f2"), msgpack_element(serde_json::json!({"b": 2}))),
    ]);
    assert_eq!(
        compute_uniform_formats(
            &cols_with_select,
            &default_projection_cols(&cols_with_select),
            &homogeneous
        ),
        vec![None, None, None, Some(DataFormat::MessagePack), None]
    );
    assert_eq!(
        compute_uniform_formats(
            &cols_without_select,
            &default_projection_cols(&cols_without_select),
            &homogeneous
        ),
        vec![None, None, Some(DataFormat::MessagePack), None]
    );

    let mixed_text = hash_projection(vec![
        (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
        (KvElement::from_text("f2"), KvElement::from_text("plain")),
    ]);
    assert_eq!(
        compute_uniform_formats(
            &cols_without_select,
            &default_projection_cols(&cols_without_select),
            &mixed_text
        ),
        vec![None, None, None, None]
    );

    let mixed_formats = hash_projection(vec![
        (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
        (KvElement::from_text("f2"), KvElement::from_text(r#"{"b":2}"#)),
    ]);
    assert_eq!(
        compute_uniform_formats(
            &cols_without_select,
            &default_projection_cols(&cols_without_select),
            &mixed_formats
        ),
        vec![None, None, None, None]
    );

    let plain_text = hash_projection(vec![
        (KvElement::from_text("f1"), KvElement::from_text("hello")),
        (KvElement::from_text("f2"), KvElement::from_text("world")),
    ]);
    assert_eq!(
        compute_uniform_formats(
            &cols_without_select,
            &default_projection_cols(&cols_without_select),
            &plain_text
        ),
        vec![None, None, None, None]
    );

    let empty = hash_projection(Vec::new());
    assert_eq!(
        compute_uniform_formats(
            &cols_without_select,
            &default_projection_cols(&cols_without_select),
            &empty
        ),
        vec![None, None, None, None]
    );
}

#[test]
fn collection_projection_hides_hash_ttl_column_unless_ttls_or_filter_active() {
    let make = |ttls: &[(&str, i64)], expiring_only: bool| {
        let field_ttls: HashMap<gpui::SharedString, i64> = ttls.iter().map(|(k, v)| ((*k).into(), *v)).collect();
        let hash = RedisHashValue::from_loaded(
            vec![
                (KvElement::from_text("f1"), KvElement::from_text("v1")),
                (KvElement::from_text("f2"), KvElement::from_text("v2")),
            ],
            2,
            true,
        )
        .with_field_ttls(field_ttls)
        .with_expiring_only(expiring_only);
        CollectionProjection::new(
            RedisValue {
                key_type: KeyType::Hash,
                data: Some(RedisValueData::Hash(Arc::new(hash))),
                ..Default::default()
            },
            true,
        )
    };

    let plain = make(&[], false);
    assert!(plain.is_table_column_visible(1));
    assert!(plain.is_table_column_visible(2));
    assert!(!plain.is_table_column_visible(HASH_TTL_COL_IX));

    let with_ttl = make(&[("f1", 60)], false);
    assert!(with_ttl.is_table_column_visible(HASH_TTL_COL_IX));

    let filter_only = make(&[], true);
    assert!(filter_only.is_table_column_visible(HASH_TTL_COL_IX));
}

#[gpui::test]
fn homogeneous_msgpack_rows_hoist_to_header_and_hide_cell_chips(cx: &mut TestAppContext) {
    let (handle, table_state) = open_table_window(
        cx,
        true,
        vec![
            (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), msgpack_element(serde_json::json!({"b": 2}))),
            (KvElement::from_text("f3"), msgpack_element(serde_json::json!({"c": 3}))),
        ],
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        let header_chip = window.within(("col-header", 3usize)).find(HEADER_FORMAT_CHIP_ID);
        assert!(header_chip.visible());
        assert_eq!(header_chip.value(), Some("messagepack"));

        let header_bounds = window.find(("col-header", 3usize)).bounds();
        let chip_bounds = header_chip.bounds();
        assert!(chip_bounds.left() >= header_bounds.left());
        assert!(chip_bounds.right() <= header_bounds.right());
        assert!(chip_bounds.top() >= header_bounds.top());
        assert!(chip_bounds.bottom() <= header_bounds.bottom());

        assert!(
            window
                .within(("col-header", 2usize))
                .try_find(HEADER_FORMAT_CHIP_ID)
                .is_none()
        );
        assert!(
            window
                .within(("col-header", 4usize))
                .try_find(HEADER_FORMAT_CHIP_ID)
                .is_none()
        );
        assert!(window.find_all(CELL_FORMAT_CHIP_ID).is_empty());
    })
    .expect("window renders");

    table_state.read_with(cx, |state, _| {
        assert_eq!(state.delegate().uniform_format(3), Some(DataFormat::MessagePack));
    });
}

#[gpui::test]
fn mixed_format_rows_keep_per_cell_chips_and_clean_header(cx: &mut TestAppContext) {
    let (handle, _) = open_table_window(
        cx,
        false,
        vec![
            (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), KvElement::from_text("plain")),
            (KvElement::from_text("f3"), KvElement::from_text(r#"{"c":3}"#)),
        ],
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        assert!(window.try_find(HEADER_FORMAT_CHIP_ID).is_none());

        let row0_chip = window.within(("row", 0usize)).find(CELL_FORMAT_CHIP_ID);
        assert_eq!(row0_chip.value(), Some("messagepack"));
        assert!(window.within(("row", 1usize)).try_find(CELL_FORMAT_CHIP_ID).is_none());
        let row2_chip = window.within(("row", 2usize)).find(CELL_FORMAT_CHIP_ID);
        assert_eq!(row2_chip.value(), Some("json"));
        assert_eq!(window.find_all(CELL_FORMAT_CHIP_ID).len(), 2);
    })
    .expect("window renders");
}

#[gpui::test]
fn plain_text_rows_show_no_chips_anywhere(cx: &mut TestAppContext) {
    let (handle, _) = open_table_window(
        cx,
        false,
        vec![
            (KvElement::from_text("f1"), KvElement::from_text("alpha")),
            (KvElement::from_text("f2"), KvElement::from_text("beta")),
        ],
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(HEADER_FORMAT_CHIP_ID).is_none());
        assert!(window.find_all(CELL_FORMAT_CHIP_ID).is_empty());
    })
    .expect("window renders");
}

#[gpui::test]
fn context_menu_copy_label_keeps_base_column_name_when_hoisted(cx: &mut TestAppContext) {
    let (handle, _) = open_table_window(
        cx,
        false,
        vec![
            (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), msgpack_element(serde_json::json!({"b": 2}))),
        ],
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window
                .within(("col-header", 2usize))
                .find(HEADER_FORMAT_CHIP_ID)
                .value(),
            Some("messagepack")
        );
        window.right_click(("row", 0usize), cx);
    })
    .expect("window opens menu");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert!(menu.find_by_label("Copy Field").visible());
        assert!(menu.find_by_label("Copy Value").visible());
        assert!(menu.try_find_by_label("Copy Value · messagepack").is_none());
    })
    .expect("popup menu renders");
}

#[gpui::test]
fn set_projection_and_set_columns_update_cached_uniform_format(cx: &mut TestAppContext) {
    let (handle, table_state) = open_table_window(
        cx,
        true,
        vec![
            (KvElement::from_text("f1"), msgpack_element(serde_json::json!({"a": 1}))),
            (KvElement::from_text("f2"), msgpack_element(serde_json::json!({"b": 2}))),
        ],
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window
                .within(("col-header", 3usize))
                .find(HEADER_FORMAT_CHIP_ID)
                .value(),
            Some("messagepack")
        );
    })
    .expect("initial render");

    table_state.update(cx, |state, cx| {
        let delegate = state.delegate_mut();
        delegate.set_projection(Arc::new(hash_projection(vec![
            (KvElement::from_text("f1"), KvElement::from_text(r#"{"a":1}"#)),
            (KvElement::from_text("f2"), KvElement::from_text(r#"{"b":2}"#)),
        ])));
        delegate.set_columns(hash_columns(false));
        state.refresh(cx);
        cx.notify();
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window
                .within(("col-header", 2usize))
                .find(HEADER_FORMAT_CHIP_ID)
                .value(),
            Some("json")
        );
        assert!(window.find_all(CELL_FORMAT_CHIP_ID).is_empty());
    })
    .expect("updated render");
}

#[gpui::test]
fn non_trailing_hidden_column_preserves_projection_col_mapping(cx: &mut TestAppContext) {
    use gpui::Role;

    init_ui(cx);
    // Stream with two fields (`secret`, `payload`): projection columns are 1=EntryId, 2=secret, 3=payload.
    // Hiding column 2 keeps column 1 (`Field`) and column 3 (`Payload`) aligned.
    let stream = RedisStreamValue::from_loaded(
        vec![
            (
                "f1".into(),
                vec![
                    ("hidden".into(), "hidden-1".into()),
                    ("payload".into(), "payload-1".into()),
                ],
            ),
            (
                "f2".into(),
                vec![
                    ("hidden".into(), "hidden-2".into()),
                    ("payload".into(), "payload-2".into()),
                ],
            ),
        ],
        2,
        true,
    );
    let projection = CollectionProjection::new(
        RedisValue {
            key_type: KeyType::Stream,
            data: Some(RedisValueData::Stream(Arc::new(stream))),
            ..Default::default()
        },
        false,
    )
    .with_hidden_cols_for_test(vec![2]);

    let mut table_state_slot = None;
    let handle: AnyWindowHandle = cx
        .open_window(size(px(900.), px(500.)), |window, cx| {
            let columns = with_leading_columns(
                vec![
                    KvTableColumn::new("Entry ID", Some(160.)),
                    KvTableColumn::new("Payload", Some(320.)),
                ],
                false,
            );
            let delegate =
                ZedisKvDelegate::new_with_projection_cols(columns, vec![0, 1, 3], Arc::new(projection), window, cx);
            let table_state = cx.new(|cx| TableState::new(delegate, window, cx));
            table_state_slot = Some(table_state.clone());
            let host = cx.new(|_| TableHost { table_state });
            Root::new(host, window, cx)
        })
        .into();
    let table_state = table_state_slot.expect("table state should initialize");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let row0_texts: Vec<String> = window
            .within(("row", 0usize))
            .find_all_by_role(Role::Label)
            .into_iter()
            .filter_map(|snap| snap.value().map(str::to_string))
            .collect();
        assert!(row0_texts.iter().any(|t| t == "payload-1"), "{row0_texts:?}");
        assert!(!row0_texts.iter().any(|t| t == "hidden-1"), "{row0_texts:?}");
        window.right_click(("row", 0usize), cx);
    })
    .expect("window renders and opens menu");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert!(menu.find_by_label("Copy Entry ID").visible());
        assert!(menu.find_by_label("Copy Payload").visible());
    })
    .expect("popup menu renders");

    table_state.read_with(cx, |state, _| {
        assert_eq!(state.delegate().visible_projection_cols(), vec![1, 3]);
    });
}

#[gpui::test]
fn narrow_or_split_columns_suppress_header_format_tag_and_hover_copy_overlay(cx: &mut TestAppContext) {
    use gpui::Role;

    let (handle, table_state) = open_table_window(
        cx,
        false,
        vec![
            (KvElement::from_text("f1"), KvElement::from_text(r#"{"sku":"ABC"}"#)),
            (KvElement::from_text("f2"), KvElement::from_text(r#"{"sku":"XYZ"}"#)),
        ],
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window
                .within(("col-header", 2usize))
                .find(HEADER_FORMAT_CHIP_ID)
                .value(),
            Some("json")
        );
        assert!(window.try_find("copy-cell-0-2").is_some());
    })
    .expect("wide render");

    table_state.update(cx, |state, cx| {
        state.delegate_mut().set_inspector_open(true);
        state.refresh(cx);
        cx.notify();
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let header_labels: Vec<Option<String>> = window
            .within(("col-header", 2usize))
            .find_all_by_role(Role::Label)
            .into_iter()
            .map(|snap| snap.value().map(str::to_string))
            .collect();
        assert_eq!(header_labels, vec![Some("Value".to_string())]);
        assert!(window.try_find(HEADER_FORMAT_CHIP_ID).is_none());
        assert!(window.try_find("copy-cell-0-2").is_none());
    })
    .expect("split render");

    table_state.update(cx, |state, cx| {
        let delegate = state.delegate_mut();
        delegate.set_inspector_open(false);
        delegate.set_columns(with_leading_columns(
            vec![
                KvTableColumn::new("Field", Some(120.)),
                KvTableColumn::new("Value", Some(120.)),
            ],
            false,
        ));
        state.refresh(cx);
        cx.notify();
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(HEADER_FORMAT_CHIP_ID).is_none());
        assert!(window.try_find("copy-cell-0-2").is_none());
    })
    .expect("narrow render");
}
