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

use gpui::{ElementId, Entity, EventEmitter, SharedString, Subscription, Window, prelude::*};
use gpui_kit::component::{
    IndexPath, Sizable,
    select::{Select, SelectEvent, SelectItem, SelectState},
};

#[derive(Clone)]
pub(crate) struct ZedisSelectOption {
    pub(crate) label: SharedString,
    pub(crate) index: usize,
}

impl SelectItem for ZedisSelectOption {
    type Value = usize;
    fn title(&self) -> SharedString {
        self.label.clone()
    }
    fn value(&self) -> &Self::Value {
        &self.index
    }
}

pub enum ZedisSelectEvent {
    Change(usize),
}

pub struct ZedisSelect {
    state: Entity<SelectState<Vec<ZedisSelectOption>>>,
    id: Option<ElementId>,
    disabled: bool,
    small: bool,
    _subscription: Subscription,
}

impl EventEmitter<ZedisSelectEvent> for ZedisSelect {}

impl ZedisSelect {
    pub fn new(items: Vec<String>, selected_index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(items, selected_index, false, window, cx)
    }

    /// Like [`ZedisSelect::new`] but the dropdown gets a search box — for long
    /// option lists (e.g. installed font families).
    pub fn new_searchable(
        items: Vec<String>,
        selected_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(items, selected_index, true, window, cx)
    }

    pub fn with_id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn with_small(mut self) -> Self {
        self.small = true;
        self
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            cx.notify();
        }
    }

    pub fn set_selected_index(&mut self, selected_index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.set_selected_index(selected_index.map(IndexPath::new), window, cx);
        });
        cx.notify();
    }

    fn build(
        items: Vec<String>,
        selected_index: Option<usize>,
        searchable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let options = items
            .into_iter()
            .enumerate()
            .map(|(i, s)| ZedisSelectOption {
                label: s.into(),
                index: i,
            })
            .collect::<Vec<_>>();
        let initial = selected_index.map(IndexPath::new);
        let state = cx.new(|cx| {
            let state = SelectState::new(options, initial, window, cx);
            if searchable { state.searchable(true) } else { state }
        });
        let subscription = cx.subscribe_in(
            &state,
            window,
            |_this, _state, event: &SelectEvent<Vec<ZedisSelectOption>>, _window, cx| {
                let SelectEvent::Confirm(value) = event;
                if let Some(index) = *value {
                    cx.emit(ZedisSelectEvent::Change(index));
                }
            },
        );
        Self {
            state,
            id: None,
            disabled: false,
            small: false,
            _subscription: subscription,
        }
    }
}

impl Render for ZedisSelect {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut select = Select::new(&self.state).disabled(self.disabled);
        if let Some(id) = &self.id {
            select = select.id(id.clone());
        }
        if self.small {
            select = select.small();
        }
        select
    }
}
