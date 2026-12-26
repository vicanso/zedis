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

//! Redis HASH editor table configuration atop [`ZedisKvTable`].

use crate::{
    components::hash_columns,
    states::{ZedisServerState, i18n_hash_editor},
    views::{ZedisKvTable, open_hash_sample_dialog},
};
use gpui::{App, Entity, Window, prelude::*};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Selectable, button::Button, menu::PopupMenuItem};
use std::rc::Rc;

/// Creates a [`ZedisKvTable`] configured for a Redis HASH key.
pub fn new_hash_kv_table(
    server_state: Entity<ZedisServerState>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ZedisKvTable> {
    let supports_field_ttl = server_state.read(cx).supports_hash_field_ttl();
    new_hash_kv_table_inner(server_state, supports_field_ttl, window, cx)
}

fn new_hash_kv_table_inner(
    server_state: Entity<ZedisServerState>,
    supports_field_ttl: bool,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ZedisKvTable> {
    let columns = hash_columns(supports_field_ttl, cx);
    let filter_server_state = server_state.clone();
    let more_server_state = server_state.clone();
    cx.new(|cx| {
        let mut table = ZedisKvTable::new(columns, server_state, window, cx);
        #[cfg(test)]
        {
            table = table.with_hash_field_ttl_for_test(supports_field_ttl, cx);
        }
        table.set_action_button_factory(Box::new(move |_window, cx| {
            if supports_field_ttl && filter_server_state.read(cx).hash_expiring_only() {
                let state_for_click = filter_server_state.clone();
                vec![
                    Button::new("hash-expiring-filter-chip")
                        .outline()
                        .selected(true)
                        .icon(IconName::X)
                        .label(i18n_hash_editor(cx, "expiring_filter_active"))
                        .tooltip(i18n_hash_editor(cx, "expiring_filter_tooltip"))
                        .on_click(move |_, _window, cx| {
                            state_for_click.update(cx, |state, cx| {
                                state.toggle_hash_expiring_only(cx);
                            });
                        })
                        .into_any_element(),
                ]
            } else {
                Vec::new()
            }
        }));
        table.set_more_menu_factory(Rc::new(move |_window, cx| {
            let sample_state = more_server_state.clone();
            let mut items = vec![
                PopupMenuItem::new(i18n_hash_editor(cx, "sample_fields_tooltip"))
                    .icon(IconName::SwatchBook)
                    .on_click(move |_, window, cx| {
                        open_hash_sample_dialog(sample_state.clone(), window, cx);
                    }),
            ];
            if supports_field_ttl {
                let active = more_server_state.read(cx).hash_expiring_only();
                let state_for_click = more_server_state.clone();
                items.push(
                    PopupMenuItem::new(i18n_hash_editor(cx, "expiring_filter_tooltip"))
                        .icon(IconName::Clock3)
                        .checked(active)
                        .on_click(move |_, _window, cx| {
                            state_for_click.update(cx, |state, cx| {
                                state.toggle_hash_expiring_only(cx);
                            });
                        }),
                );
            }
            items
        }));
        table
    })
}

#[cfg(test)]
mod tests {
    use super::new_hash_kv_table_inner;
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::states::{
        KeyType, KvElement, RedisHashValue, RedisValue, RedisValueData, ServerEvent, ZedisServerState, i18n_kv_table,
    };
    use crate::test_support::init_ui;
    use gpui::{AppContext, ElementId, SharedString, TestAppContext, px, size};
    use gpui_kit::component::Root;
    use gpui_kit::component::table::TableDelegate;
    use gpui_kit::test::TestWindowExt;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn hash_value_with_ttls(ttls: &[(&str, i64)], expiring_only: bool) -> RedisValue {
        let field_ttls: HashMap<SharedString, i64> = ttls.iter().map(|(k, v)| ((*k).into(), *v)).collect();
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
        RedisValue {
            key_type: KeyType::Hash,
            data: Some(RedisValueData::Hash(Arc::new(hash))),
            ..Default::default()
        }
    }

    #[gpui::test]
    fn hash_editor_auto_hides_empty_ttl_column_while_keeping_entry_panel_ttl(cx: &mut TestAppContext) {
        init_ui(cx);
        cx.update(|cx| {
            gpui_kit::component::Theme::update(cx, |theme| {
                theme.font_size = px(DEFAULT_UI_FONT_SIZE);
            });
        });
        let server_state = cx.new(|_| ZedisServerState::default());
        server_state.update(cx, |state, _| {
            state.show_value_for_test(hash_value_with_ttls(&[], false));
        });

        let mut table_slot = None;
        let handle = cx.open_window(size(px(1000.), px(600.)), |window, cx| {
            let table = new_hash_kv_table_inner(server_state.clone(), true, window, cx);
            table_slot = Some(table.clone());
            Root::new(table, window, cx)
        });
        let table = table_slot.expect("hash table should open");

        let value_width_without_ttl = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                for id in ["hash-sample-btn", "hash-expiring-filter-btn", "kv-table-export-btn"] {
                    assert!(
                        window.try_find(id).is_none(),
                        "{id} should live inside kv-table-more-btn"
                    );
                }
                for id in ["add-value-btn", "kv-table-multi-select-toggle", "kv-table-more-btn"] {
                    let h = window.find(id).bounds().size.height.as_f32();
                    assert!((h - 28.0).abs() < 1.0, "{id} should render at Medium (~28px), got {h}");
                }
                assert!(window.try_find(("col-header", 3usize)).is_none());
                let table_ref = table.read(cx);
                assert_eq!(table_ref.columns_len_for_test(), 3);
                let delegate = table_ref.delegate_for_test(cx);
                assert_eq!(delegate.columns_count(cx), 3);
                assert_eq!(delegate.visible_projection_cols(), vec![1, 2]);
                let width = delegate.column(2, cx).width;

                window.click("add-value-btn", cx);
                width
            })
            .expect("initial render and add click");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let ttl_label = i18n_kv_table(cx, "field_ttl");
            let ttl_placeholder = i18n_kv_table(cx, "field_ttl_placeholder");
            let ttl_input_id = (
                ElementId::from("kv-table-edit-form"),
                SharedString::from(format!("field-{ttl_label}")),
            );
            let ttl_input = window.within("kv-table-on-edit-overlay").find(ttl_input_id);
            assert!(ttl_input.visible());
            assert_eq!(ttl_input.placeholder(), Some(ttl_placeholder.as_ref()));
            window.press("escape", cx);
        })
        .expect("entry panel renders");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("kv-table-on-edit-overlay").is_none());
            window.click(("row", 0usize), cx);
        })
        .expect("row click opens edit panel");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let ttl_label = i18n_kv_table(cx, "field_ttl");
            let ttl_input_id = (
                ElementId::from("kv-table-edit-form"),
                SharedString::from(format!("field-{ttl_label}")),
            );
            assert!(window.within("kv-table-on-edit-overlay").find(ttl_input_id).visible());
            window.press("escape", cx);
        })
        .expect("edit panel shows TTL input");

        server_state.update(cx, |state, cx| {
            state.show_value_for_test(hash_value_with_ttls(&[("f1", 120)], false));
            cx.emit(ServerEvent::ValueUpdated);
        });
        cx.run_until_parked();

        let value_width_with_ttl = cx
            .update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert!(window.find(("col-header", 3usize)).visible());
                let delegate = table.read(cx).delegate_for_test(cx);
                assert_eq!(delegate.columns_count(cx), 4);
                assert_eq!(delegate.visible_projection_cols(), vec![1, 2, 3]);
                delegate.column(2, cx).width
            })
            .expect("render with TTL");
        assert!(
            value_width_without_ttl > value_width_with_ttl,
            "hidden TTL column should return width to Value ({value_width_without_ttl} > {value_width_with_ttl})"
        );

        server_state.update(cx, |state, cx| {
            state.show_value_for_test(hash_value_with_ttls(&[], false));
            cx.emit(ServerEvent::ValueUpdated);
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(("col-header", 3usize)).is_none());
            let delegate = table.read(cx).delegate_for_test(cx);
            assert_eq!(delegate.columns_count(cx), 3);
            assert_eq!(delegate.visible_projection_cols(), vec![1, 2]);
        })
        .expect("render after TTL removed");

        server_state.update(cx, |state, cx| {
            state.show_value_for_test(hash_value_with_ttls(&[], true));
            cx.emit(ServerEvent::ValueUpdated);
        });
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(("col-header", 3usize)).visible());
            let delegate = table.read(cx).delegate_for_test(cx);
            assert_eq!(delegate.columns_count(cx), 4);
            assert_eq!(delegate.visible_projection_cols(), vec![1, 2, 3]);
        })
        .expect("render with expiring_only active");
    }
}
