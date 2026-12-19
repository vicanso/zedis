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

//! Dialog forms and inline validation for `GEOADD` and `GEODIST`.

use super::*;
use gpui_kit::TestSupportExt;

const MAX_LON: f64 = 180.0;
const MAX_MERCATOR_LAT: f64 = 85.051_128_78;

const GEO_ADD_LON_INPUT_ID: &str = "geo-add-lon-input";
const GEO_ADD_LAT_INPUT_ID: &str = "geo-add-lat-input";
const GEO_ADD_MEMBER_INPUT_ID: &str = "geo-add-member-input";
const GEO_ADD_LON_ERROR_ID: &str = "geo-add-lon-error";
const GEO_ADD_LAT_ERROR_ID: &str = "geo-add-lat-error";
const GEO_ADD_MEMBER_ERROR_ID: &str = "geo-add-member-error";

const GEO_DIST_FROM_INPUT_ID: &str = "geo-dist-from-input";
const GEO_DIST_TO_INPUT_ID: &str = "geo-dist-to-input";
const GEO_DIST_FROM_ERROR_ID: &str = "geo-dist-from-error";
const GEO_DIST_TO_ERROR_ID: &str = "geo-dist-to-error";

fn parse_finite_in_range(raw: &str, min: f64, max: f64) -> Option<f64> {
    let value = raw.trim().parse::<f64>().ok()?;
    (value.is_finite() && (min..=max).contains(&value)).then_some(value)
}

fn render_geo_field(
    field_id: &'static str,
    label: &SharedString,
    input_id: &'static str,
    state: &Entity<InputState>,
    error_id: &'static str,
    error: Option<&SharedString>,
    cx: &App,
) -> impl IntoElement {
    let muted = cx.theme().muted_foreground;
    let danger = cx.theme().danger;
    v_flex()
        .id(field_id)
        .w_full()
        .gap_1()
        .child(Label::new(label.clone()).text_xs().text_color(muted))
        .child(Input::new(state).id(input_id))
        .when_some(error.cloned(), |this, err| {
            this.child(
                div()
                    .id(error_id)
                    .test_support()
                    .child(Label::new(err).text_xs().text_color(danger).whitespace_normal()),
            )
        })
}

pub(super) struct GeoAddForm {
    lon: Entity<InputState>,
    lat: Entity<InputState>,
    member: Entity<InputState>,
    lon_label: SharedString,
    lat_label: SharedString,
    member_label: SharedString,
    hint: SharedString,
    lon_error: Option<SharedString>,
    lat_error: Option<SharedString>,
    member_error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl GeoAddForm {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let lon = cx.new(|cx| InputState::new(window, cx).placeholder("0.0"));
        let lat = cx.new(|cx| InputState::new(window, cx).placeholder("0.0"));
        let member = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe(&lon, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.lon_error.take().is_some() {
                    cx.notify();
                }
            }),
            cx.subscribe(&lat, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.lat_error.take().is_some() {
                    cx.notify();
                }
            }),
            cx.subscribe(&member, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.member_error.take().is_some() {
                    cx.notify();
                }
            }),
        ];
        Self {
            lon,
            lat,
            member,
            lon_label: i18n_geo_map(cx, "add_lon"),
            lat_label: i18n_geo_map(cx, "add_lat"),
            member_label: i18n_geo_map(cx, "add_member"),
            hint: i18n_geo_map(cx, "add_hint"),
            lon_error: None,
            lat_error: None,
            member_error: None,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn try_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(f64, f64, String)> {
        let lon = parse_finite_in_range(self.lon.read(cx).value().as_ref(), -MAX_LON, MAX_LON);
        let lat = parse_finite_in_range(self.lat.read(cx).value().as_ref(), -MAX_MERCATOR_LAT, MAX_MERCATOR_LAT);
        let member = self.member.read(cx).value().trim().to_string();

        self.lon_error = lon.is_none().then(|| i18n_geo_map(cx, "lon_invalid"));
        self.lat_error = lat.is_none().then(|| i18n_geo_map(cx, "lat_invalid"));
        self.member_error = member.is_empty().then(|| i18n_geo_map(cx, "member_required"));
        cx.notify();

        let focus_target = if self.lon_error.is_some() {
            Some(self.lon.clone())
        } else if self.lat_error.is_some() {
            Some(self.lat.clone())
        } else if self.member_error.is_some() {
            Some(self.member.clone())
        } else {
            None
        };
        if let Some(target) = focus_target {
            target.update(cx, |state, cx| state.focus(window, cx));
            return None;
        }

        Some((lon?, lat?, member))
    }
}

impl Render for GeoAddForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .w_full()
            .gap_3()
            .child(render_geo_field(
                "geo-add-lon-field",
                &self.lon_label,
                GEO_ADD_LON_INPUT_ID,
                &self.lon,
                GEO_ADD_LON_ERROR_ID,
                self.lon_error.as_ref(),
                cx,
            ))
            .child(render_geo_field(
                "geo-add-lat-field",
                &self.lat_label,
                GEO_ADD_LAT_INPUT_ID,
                &self.lat,
                GEO_ADD_LAT_ERROR_ID,
                self.lat_error.as_ref(),
                cx,
            ))
            .child(render_geo_field(
                "geo-add-member-field",
                &self.member_label,
                GEO_ADD_MEMBER_INPUT_ID,
                &self.member,
                GEO_ADD_MEMBER_ERROR_ID,
                self.member_error.as_ref(),
                cx,
            ))
            .child(
                Label::new(self.hint.clone())
                    .text_xs()
                    .text_color(muted)
                    .whitespace_normal(),
            )
    }
}

pub(super) struct GeoDistanceForm {
    from: Entity<InputState>,
    to: Entity<InputState>,
    from_label: SharedString,
    to_label: SharedString,
    from_error: Option<SharedString>,
    to_error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl GeoDistanceForm {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let from = cx.new(|cx| InputState::new(window, cx));
        let to = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe(&from, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.from_error.take().is_some() {
                    cx.notify();
                }
            }),
            cx.subscribe(&to, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && this.to_error.take().is_some() {
                    cx.notify();
                }
            }),
        ];
        Self {
            from,
            to,
            from_label: i18n_geo_map(cx, "dist_from"),
            to_label: i18n_geo_map(cx, "dist_to"),
            from_error: None,
            to_error: None,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn try_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(String, String)> {
        let from = self.from.read(cx).value().trim().to_string();
        let to = self.to.read(cx).value().trim().to_string();

        self.from_error = from.is_empty().then(|| i18n_geo_map(cx, "member_required"));
        self.to_error = to.is_empty().then(|| i18n_geo_map(cx, "member_required"));
        cx.notify();

        if self.from_error.is_some() {
            self.from.update(cx, |state, cx| state.focus(window, cx));
            return None;
        }
        if self.to_error.is_some() {
            self.to.update(cx, |state, cx| state.focus(window, cx));
            return None;
        }

        Some((from, to))
    }
}

impl Render for GeoDistanceForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .gap_3()
            .child(render_geo_field(
                "geo-dist-from-field",
                &self.from_label,
                GEO_DIST_FROM_INPUT_ID,
                &self.from,
                GEO_DIST_FROM_ERROR_ID,
                self.from_error.as_ref(),
                cx,
            ))
            .child(render_geo_field(
                "geo-dist-to-field",
                &self.to_label,
                GEO_DIST_TO_INPUT_ID,
                &self.to,
                GEO_DIST_TO_ERROR_ID,
                self.to_error.as_ref(),
                cx,
            ))
    }
}

impl ZedisGeoMap {
    /// `GEOADD`: longitude, latitude, member name.
    ///
    /// Longitude first, which is the opposite of how coordinates are
    /// usually spoken — both fields are labelled for that reason, and the
    /// dialog is the only way to put a point in a geo key at all: the
    /// sorted-set editor would need a geohash score nobody computes by hand.
    pub(super) fn add_point_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| GeoAddForm::new(window, cx));
        let focus_lon = form.read(cx).lon.clone();
        let body_view = form.clone();
        let submit = form;
        let map = cx.entity().downgrade();

        ZedisDialog::new(i18n_geo_map(cx, "add_title"))
            .w(px(420.))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body_view.clone())
            .on_ok(move |_, window, cx| {
                let Some((lon, lat, member)) = submit.update(cx, |this, cx| this.try_submit(window, cx)) else {
                    return false;
                };
                if let Some(map) = map.upgrade() {
                    map.update(cx, |this, inner| this.run_geo_add(lon, lat, member, inner));
                }
                true
            })
            .open(window, cx);
        focus_lon.update(cx, |state, cx| state.focus(window, cx));
    }

    /// `GEODIST`: two member names → metres, reported in the search bar.
    pub(super) fn distance_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| GeoDistanceForm::new(window, cx));
        let focus_from = form.read(cx).from.clone();
        let body_view = form.clone();
        let submit = form;
        let map = cx.entity().downgrade();

        ZedisDialog::new(i18n_geo_map(cx, "dist_title"))
            .w(px(420.))
            .ok_text(i18n_common(cx, "confirm"))
            .cancel_text(i18n_common(cx, "cancel"))
            .button_props(
                dialog_button_props(cx)
                    .ok_text(i18n_common(cx, "confirm"))
                    .cancel_text(i18n_common(cx, "cancel")),
            )
            .child(move || body_view.clone())
            .on_ok(move |_, window, cx| {
                let Some((from, to)) = submit.update(cx, |this, cx| this.try_submit(window, cx)) else {
                    return false;
                };
                if let Some(map) = map.upgrade() {
                    map.update(cx, |this, inner| this.run_geo_dist(from, to, inner));
                }
                true
            })
            .open(window, cx);
        focus_from.update(cx, |state, cx| state.focus(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::DEFAULT_UI_FONT_SIZE;
    use crate::test_support::init_ui;
    use gpui::{AppContext, Focusable};
    use gpui_kit::component::{Root, Theme};
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn finite_range_rejects_non_finite_and_out_of_bounds_values() {
        assert_eq!(parse_finite_in_range(" -180.0 ", -MAX_LON, MAX_LON), Some(-180.0));
        assert_eq!(parse_finite_in_range("180", -MAX_LON, MAX_LON), Some(180.0));
        assert_eq!(parse_finite_in_range("180.0001", -MAX_LON, MAX_LON), None);
        assert_eq!(parse_finite_in_range("-180.0001", -MAX_LON, MAX_LON), None);
        assert_eq!(parse_finite_in_range("NaN", -MAX_LON, MAX_LON), None);
        assert_eq!(parse_finite_in_range("inf", -MAX_LON, MAX_LON), None);

        assert_eq!(
            parse_finite_in_range("85.05112878", -MAX_MERCATOR_LAT, MAX_MERCATOR_LAT),
            Some(85.051_128_78)
        );
        assert_eq!(
            parse_finite_in_range("85.06", -MAX_MERCATOR_LAT, MAX_MERCATOR_LAT),
            None
        );
        assert_eq!(parse_finite_in_range("99", -MAX_MERCATOR_LAT, MAX_MERCATOR_LAT), None);
    }

    #[gpui::test]
    fn geo_add_form_shows_inline_errors_focuses_invalid_field_and_clears_on_edit(cx: &mut gpui::TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let mut form_entity = None;
        let handle = cx.open_window(size(px(480.), px(420.)), |window, cx| {
            let view = cx.new(|cx| GeoAddForm::new(window, cx));
            form_entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let form = form_entity.expect("geo add form builds");

        // Submitting empty fields renders per-field inline errors and focuses longitude.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let result = form.update(cx, |this, cx| this.try_submit(window, cx));
            assert!(result.is_none());
            window.render_frame(cx);
            assert!(window.find(GEO_ADD_LON_ERROR_ID).visible());
            assert!(window.find(GEO_ADD_LAT_ERROR_ID).visible());
            assert!(window.find(GEO_ADD_MEMBER_ERROR_ID).visible());
            let lon_focus = form.read(cx).lon.read(cx).focus_handle(cx);
            assert!(lon_focus.is_focused(window));
        })
        .expect("empty validation window updates");

        // Typing into each field immediately clears its inline error.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(GEO_ADD_LON_INPUT_ID, cx);
            window.input("116.40", cx);
            window.click(GEO_ADD_LAT_INPUT_ID, cx);
            window.input("99", cx);
            window.click(GEO_ADD_MEMBER_INPUT_ID, cx);
            window.input("beijing", cx);
        })
        .expect("input values update");
        cx.run_until_parked();

        // Re-submitting with invalid lat (99) shows only lat error and focuses lat.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(GEO_ADD_LON_ERROR_ID).is_none());
            assert!(window.try_find(GEO_ADD_LAT_ERROR_ID).is_none());
            assert!(window.try_find(GEO_ADD_MEMBER_ERROR_ID).is_none());

            let result = form.update(cx, |this, cx| this.try_submit(window, cx));
            assert!(result.is_none());
            window.render_frame(cx);
            assert!(window.try_find(GEO_ADD_LON_ERROR_ID).is_none());
            assert!(window.find(GEO_ADD_LAT_ERROR_ID).visible());
            assert!(window.try_find(GEO_ADD_MEMBER_ERROR_ID).is_none());
            let lat_focus = form.read(cx).lat.read(cx).focus_handle(cx);
            assert!(lat_focus.is_focused(window));
        })
        .expect("invalid latitude focuses lat field");

        // Editing latitude immediately clears its inline error and lets valid submit pass.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(GEO_ADD_LAT_INPUT_ID, cx);
            window.press("backspace", cx);
            window.press("backspace", cx);
            window.input("39.90", cx);
        })
        .expect("edit latitude clears error");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(GEO_ADD_LAT_ERROR_ID).is_none());
            let result = form.update(cx, |this, cx| this.try_submit(window, cx));
            assert_eq!(result, Some((116.40, 39.90, "beijing".to_string())));
        })
        .expect("valid geo add submits");
    }

    #[gpui::test]
    fn geo_distance_form_shows_inline_errors_and_clears_on_edit(cx: &mut gpui::TestAppContext) {
        init_ui(cx);
        cx.update(|cx| Theme::update(cx, |theme| theme.font_size = px(DEFAULT_UI_FONT_SIZE)));
        let mut form_entity = None;
        let handle = cx.open_window(size(px(480.), px(320.)), |window, cx| {
            let view = cx.new(|cx| GeoDistanceForm::new(window, cx));
            form_entity = Some(view.clone());
            Root::new(view, window, cx)
        });
        let form = form_entity.expect("geo distance form builds");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let result = form.update(cx, |this, cx| this.try_submit(window, cx));
            assert!(result.is_none());
            window.render_frame(cx);
            assert!(window.find(GEO_DIST_FROM_ERROR_ID).visible());
            assert!(window.find(GEO_DIST_TO_ERROR_ID).visible());
            let from_focus = form.read(cx).from.read(cx).focus_handle(cx);
            assert!(from_focus.is_focused(window));
        })
        .expect("empty distance submit fails with inline errors");

        // Fill `from`, leave `to` empty -> `from` error clears, `to` stays errored and gets focus.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(GEO_DIST_FROM_INPUT_ID, cx);
            window.input("beijing", cx);
        })
        .expect("typing from member clears its error");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(GEO_DIST_FROM_ERROR_ID).is_none());
            assert!(window.find(GEO_DIST_TO_ERROR_ID).visible());
            let result = form.update(cx, |this, cx| this.try_submit(window, cx));
            assert!(result.is_none());
            let to_focus = form.read(cx).to.read(cx).focus_handle(cx);
            assert!(to_focus.is_focused(window));
        })
        .expect("missing destination focuses to field");

        cx.update_window(handle.into(), |_, window, cx| {
            window.click(GEO_DIST_TO_INPUT_ID, cx);
            window.input("shanghai", cx);
        })
        .expect("typing to member clears its error");
        cx.run_until_parked();

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(GEO_DIST_TO_ERROR_ID).is_none());
            let result = form.update(cx, |this, cx| this.try_submit(window, cx));
            assert_eq!(result, Some(("beijing".to_string(), "shanghai".to_string())));
        })
        .expect("valid geo distance submits");
    }
}
