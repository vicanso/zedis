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

#[cfg(target_family = "wasm")]
use crate::assets::Assets;
#[cfg(target_family = "wasm")]
use crate::views::focus_button;
// What only the desktop's menu lists: the application's own chores (settings,
// updates, logs, diagnostics).
#[cfg(target_family = "wasm")]
use crate::helpers::hot_key_label;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{DiagnosticsAction, UpdateAction, hot_key_table, humanize_keystroke, is_app_store_build};
use crate::helpers::{
    MemuAction, MultiSearchAction, PaletteAction, ShortcutsAction, get_mono_font_family, prod_banner_colors,
    resolve_tag_chip, with_hot_key,
};
use crate::states::i18n_shortcuts;
#[cfg(target_family = "wasm")]
use crate::states::page_account;
#[cfg(any(target_family = "wasm", test))]
use crate::states::{account_is_read_only, i18n_account};
use crate::views::update_prompt;
use crate::{
    connection::{get_server, signed_in_to_bridge},
    states::{
        GlobalEvent, LocaleAction, Route, SelectThemeAction, SettingsAction, ThemeAction, ZedisGlobalStore,
        i18n_sidebar, i18n_status_bar, toggle_sidebar_collapsed_and_save,
    },
};
use gpui::{
    Anchor, AnyElement, App, Context, Decorations, Div, Rems, SharedString, Subscription, Window, prelude::*, rems,
};
#[cfg(target_family = "wasm")]
use gpui::{Image, ImageFormat, img};
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, StyledExt, TITLE_BAR_HEIGHT, ThemeMode, ThemeRegistry,
    TitleBar,
    button::{Button, ButtonVariants},
    h_flex,
    kbd::Kbd,
    label::Label,
    menu::{DropdownMenu, PopupMenu, PopupMenuItem},
    tag::Tag,
    tooltip::Tooltip,
};
#[cfg(target_family = "wasm")]
use std::sync::Arc;
use zedis_core::string::format_host_port;

#[cfg(not(target_family = "wasm"))]
fn fallback_menu_kbd(hot_key_id: &str, cx: &App) -> Option<Kbd> {
    let effective = hot_key_table().iter().find(|hk| hk.id == hot_key_id)?.effective();
    let kbd = gpui::KeyBinding::load(effective, Box::new(MultiSearchAction::Toggle), None, false, None, cx)
        .ok()
        .and_then(|binding| {
            binding.keystrokes().first().map(|ks| {
                Kbd::new(gpui::Keystroke {
                    modifiers: *ks.modifiers(),
                    key: ks.key().into(),
                    key_char: None,
                })
            })
        })
        .unwrap_or_else(|| Kbd::label(humanize_keystroke(effective)));
    Some(kbd.p_0().flex_nowrap().border_0().bg(gpui::transparent_white()))
}

#[cfg(target_family = "wasm")]
fn fallback_menu_kbd(hot_key_id: &str, _cx: &App) -> Option<Kbd> {
    let label = hot_key_label(hot_key_id)?;
    Some(
        Kbd::label(label)
            .p_0()
            .flex_nowrap()
            .border_0()
            .bg(gpui::transparent_white()),
    )
}

/// Centered title-bar server identity trigger (tooltip + UI test target).
pub(crate) const TITLE_SERVER_IDENTITY_ID: &str = "zedis-titlebar-identity";

/// Title-bar sidebar collapse/expand button ID (shared across desktop, web, and root tests).
pub(crate) const SIDEBAR_RAIL_TOGGLE_ID: &str = "sidebar-rail-toggle";

/// Rem cap so long connection names truncate with ellipsis before squeezing window controls.
const TITLE_SERVER_NAME_MAX_WIDTH: Rems = rems(16.0);

/// Rem cap so long endpoint + DB labels truncate with ellipsis on narrow windows.
const TITLE_SERVER_HOST_MAX_WIDTH: Rems = rems(13.5);

/// Resolved display parts for the centered title-bar server identity.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TitleParts {
    primary: SharedString,
    secondary: SharedString,
    tooltip: SharedString,
}

/// Format the visible title-bar identity (`primary`, `secondary`) and full hover `tooltip`.
///
/// Omits `host:port` from `secondary` when `name.trim()` (ASCII case-insensitive)
/// matches `host.trim()` or `"{host}:{port}"` so host-named servers do not repeat
/// the address beside the title, while preserving `name · host:port · db N [· PROD]`
/// in `tooltip`.
fn title_parts(name: &str, host: &str, port: u16, db: usize, prod_label: Option<&str>) -> TitleParts {
    let trimmed_name = name.trim();
    let trimmed_host = host.trim();
    let host_port = format!("{trimmed_host}:{port}");
    let bracketed = format_host_port(trimmed_host, port);
    let matches_host = !trimmed_host.is_empty()
        && (trimmed_name.eq_ignore_ascii_case(trimmed_host)
            || trimmed_name.eq_ignore_ascii_case(&host_port)
            || trimmed_name.eq_ignore_ascii_case(&bracketed));
    let secondary: SharedString = if matches_host {
        format!("db {db}").into()
    } else {
        format!("{host_port} · db {db}").into()
    };
    let tooltip: SharedString = match prod_label {
        Some(label) => format!("{trimmed_name} · {host_port} · db {db} · {label}").into(),
        None => format!("{trimmed_name} · {host_port} · db {db}").into(),
    };
    TitleParts {
        primary: SharedString::from(trimmed_name.to_string()),
        secondary,
        tooltip,
    }
}

/// Centered title-bar identity for the active connection (hidden on Home).
struct TitleBarServerInfo {
    parts: TitleParts,
    /// High-risk (PROD) chip — only set when `is_high_risk_tag()`.
    prod_label: Option<SharedString>,
}

pub struct ZedisTitleBar {
    _subscriptions: Vec<Subscription>,
}

impl ZedisTitleBar {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Re-render whenever the active server changes (selection,
        // clear, or a rename via the server list) so the centered
        // title stays in sync.
        let global_state = cx.global::<ZedisGlobalStore>().state();
        let subscription = cx.subscribe(&global_state, |_this, _global_state, event, cx| {
            if matches!(
                event,
                GlobalEvent::ServerSelected(..)
                    | GlobalEvent::ServerListUpdated
                    | GlobalEvent::RouteChanged(..)
                    | GlobalEvent::UpdateAvailable
                    | GlobalEvent::UpdateDownloadProgress
            ) {
                cx.notify();
            }
        });
        let observation = cx.observe(&global_state, |_this, _global_state, cx| cx.notify());

        Self {
            _subscriptions: vec![subscription, observation],
        }
    }

    /// Resolve the active connection's title-bar identity, if any.
    ///
    /// The selected server is persisted across restarts, but the Home
    /// page is a server-agnostic chooser — showing the previously
    /// selected name there is misleading, so hide it on `Route::Home`.
    fn selected_server_info(cx: &App) -> Option<TitleBarServerInfo> {
        let state = cx.global::<ZedisGlobalStore>().read(cx);
        if !matches!(state.route(), Route::Server { .. }) {
            return None;
        }
        let (server_id, db) = state.selected_server()?.clone();
        let server = get_server(&server_id).ok()?;
        // PROD / high-risk only — Dev/UAT stay in the status bar so the
        // title bar doesn't grow a chip on every low-risk connection.
        let prod_label = if server.is_high_risk_tag() {
            Some(
                server
                    .tag_label()
                    .map(|s| SharedString::from(s.to_string()))
                    .unwrap_or_else(|| SharedString::from("PROD")),
            )
        } else {
            None
        };
        let parts = title_parts(&server.name, &server.host, server.port, db, prod_label.as_deref());
        Some(TitleBarServerInfo { parts, prod_label })
    }

    fn render_settings_menu(this: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        // Theme: appearance mode (light / dark / follow-system) followed by the
        // registered color themes, all in one submenu so the top-level menu
        // stays short. None of light/dark/system is checked while a named theme
        // overrides the mode; the registry's built-in default light/dark are
        // skipped because light/dark already select them.
        let this = this
            // Header: app name + version, like Zed's account menu. Disabled so
            // it reads as a title rather than a clickable row.
            .item(
                PopupMenuItem::element(|_window, _cx| {
                    Label::new(concat!("Zedis v", env!("CARGO_PKG_VERSION"))).font_semibold()
                })
                .disabled(true),
            )
            .separator()
            .label(i18n_sidebar(cx, "preferences"))
            .submenu_with_icon(
                Some(Icon::new(IconName::SwatchBook)),
                i18n_sidebar(cx, "theme"),
                window,
                cx,
                |submenu, _window, cx| {
                    let store = cx.global::<ZedisGlobalStore>().read(cx);
                    let has_named_theme = store.theme_name().is_some();
                    let theme = store.theme();
                    let current = store.theme_name();
                    let light_checked = !has_named_theme && theme == Some(ThemeMode::Light);
                    let dark_checked = !has_named_theme && theme == Some(ThemeMode::Dark);
                    let system_checked = !has_named_theme && theme.is_none();
                    let mut submenu = submenu
                        .menu_element_with_check(light_checked, Box::new(ThemeAction::Light), |_, cx| {
                            Label::new(i18n_sidebar(cx, "light"))
                        })
                        .menu_element_with_check(dark_checked, Box::new(ThemeAction::Dark), |_, cx| {
                            Label::new(i18n_sidebar(cx, "dark"))
                        })
                        .menu_element_with_check(system_checked, Box::new(ThemeAction::System), |_, cx| {
                            Label::new(i18n_sidebar(cx, "system"))
                        })
                        .separator();
                    let registry = ThemeRegistry::global(cx);
                    let default_light = registry.default_light_theme().name.clone();
                    let default_dark = registry.default_dark_theme().name.clone();
                    for config in registry.sorted_themes() {
                        let name = config.name.clone();
                        if name == default_light || name == default_dark {
                            continue;
                        }
                        let checked = current.as_deref() == Some(&*name);
                        let action = Box::new(SelectThemeAction { name: name.to_string() });
                        submenu =
                            submenu.menu_element_with_check(checked, action, move |_, _cx| Label::new(name.clone()));
                    }
                    submenu
                },
            )
            // Language: pick the UI locale. Native names so each stays
            // recognizable regardless of the current language; active one checked.
            .submenu_with_icon(
                Some(Icon::new(IconName::Languages)),
                i18n_sidebar(cx, "language"),
                window,
                cx,
                |submenu, _window, cx| {
                    let current = cx.global::<ZedisGlobalStore>().read(cx).locale().to_string();
                    let mut submenu = submenu;
                    for (action, code, name) in [
                        (LocaleAction::En, "en", "English"),
                        (LocaleAction::Zh, "zh", "中文"),
                        (LocaleAction::ZhTw, "zh-TW", "繁體中文"),
                        (LocaleAction::Ru, "ru", "Русский"),
                        (LocaleAction::Ja, "ja", "日本語"),
                        (LocaleAction::Ko, "ko", "한국어"),
                        (LocaleAction::Pt, "pt", "Português"),
                        (LocaleAction::Es, "es", "Español"),
                        (LocaleAction::De, "de", "Deutsch"),
                        (LocaleAction::Fr, "fr", "Français"),
                    ] {
                        let checked = current == code;
                        submenu =
                            submenu.menu_element_with_check(checked, Box::new(action), move |_, _cx| Label::new(name));
                    }
                    submenu
                },
            );

        // App actions, shown with their shortcuts (Zed-style flat items).
        let this = this.separator().menu_with_icon(
            i18n_sidebar(cx, "command_palette"),
            Icon::new(IconName::Command),
            Box::new(PaletteAction::Toggle),
        );
        // Multi-database search (⌘⇧F): the only global overlay without a
        // click entry — surfaced here beside the palette for parity and
        // discoverability. Label reuses the shortcuts-panel string.
        // On macOS `cmd-shift-f` is globally shadowed in dispatch by `Replace`
        // (for searchable editors), so render the fallback `Kbd` hint cleanly
        // when `PopupMenu`'s global lookup returns `None`.
        let multi_search_label = i18n_shortcuts(cx, "multi_search");
        let this = this.item(
            PopupMenuItem::element(move |window, cx| {
                let hotkeys_bound = Kbd::global_binding_for_action(&PaletteAction::Toggle, window).is_some()
                    || Kbd::global_binding_for_action(&ShortcutsAction::Toggle, window).is_some();
                let kbd = (hotkeys_bound
                    && Kbd::global_binding_for_action(&MultiSearchAction::Toggle, window).is_none())
                .then(|| fallback_menu_kbd("multi_search", cx))
                .flatten();
                gpui::div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        gpui::div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(multi_search_label.clone()),
                    )
                    .children(kbd)
            })
            .icon(Icon::new(IconName::Search))
            .accessibility_label(i18n_shortcuts(cx, "multi_search"))
            .action(Box::new(MultiSearchAction::Toggle)),
        );
        let this = this
            .menu_with_icon(
                i18n_sidebar(cx, "keyboard_shortcuts"),
                Icon::new(IconName::Keyboard),
                Box::new(ShortcutsAction::Toggle),
            )
            .separator();
        let this = Self::application_items(this, window, cx);
        #[cfg(not(target_family = "wasm"))]
        {
            // The last item ends the session: the process, or — where this is a
            // page signed in to a bridge — the login. A tab cannot quit, and
            // until this was here it could not sign out either.
            if signed_in_to_bridge() {
                this.menu_with_icon(
                    format!("{}…", i18n_sidebar(cx, "account")),
                    Icon::new(IconName::CircleUser),
                    Box::new(MemuAction::Account),
                )
                .menu_with_icon(
                    i18n_sidebar(cx, "sign_out"),
                    Icon::new(IconName::Power),
                    Box::new(MemuAction::SignOut),
                )
            } else {
                this.menu_with_icon(
                    i18n_sidebar(cx, "quit"),
                    Icon::new(IconName::Power),
                    Box::new(MemuAction::Quit),
                )
            }
        }
        #[cfg(target_family = "wasm")]
        {
            this
        }
    }

    /// The application's own chores, none of which a page has: the schema
    /// and viewer settings are desktop panels, About is a window (a tab
    /// is one canvas and cannot open a second), and updates, the logs
    /// folder and the diagnostics bundle are about an installed program
    /// and its files. They used to be listed in the browser too, each of
    /// them silent when picked.
    #[cfg(not(target_family = "wasm"))]
    fn application_items(this: PopupMenu, _window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        this.menu_with_icon(
            format!("{}…", i18n_sidebar(cx, "settings")),
            Icon::new(IconName::Settings2),
            Box::new(SettingsAction::Editor),
        )
        .menu_with_icon(
            format!("{}…", i18n_sidebar(cx, "proto_settings")),
            Icon::new(IconName::SwatchBook),
            Box::new(SettingsAction::Protos),
        )
        .menu_with_icon(
            format!("{}…", i18n_sidebar(cx, "script_settings")),
            Icon::new(IconName::Binary),
            Box::new(SettingsAction::Scripts),
        )
        .separator()
        // App Store builds update via the App Store — hide the manual check.
        .when(!is_app_store_build(), |this| {
            this.menu_with_icon(
                i18n_sidebar(cx, "check_updates"),
                Icon::new(IconName::RefreshCw),
                Box::new(UpdateAction::Check),
            )
        })
        .menu_with_icon(
            i18n_sidebar(cx, "open_logs"),
            Icon::new(IconName::HardDrive),
            Box::new(MemuAction::OpenLogs),
        )
        .menu_with_icon(
            i18n_sidebar(cx, "export_diagnostics"),
            Icon::new(IconName::Download),
            Box::new(DiagnosticsAction::Export),
        )
        .menu_with_icon(
            i18n_sidebar(cx, "about"),
            Icon::new(IconName::Info),
            Box::new(MemuAction::About),
        )
        .item(
            PopupMenuItem::new("GitHub")
                .icon(IconName::Github)
                .on_click(|_, _, cx| cx.open_url("https://github.com/vicanso/zedis")),
        )
        .separator()
    }

    /// What a page keeps of all that is Settings itself, as a dialog over
    /// the page (`open_settings`), and the proto viewers, whose schema a
    /// page compiles from its text; the script viewers run a program and
    /// stay the desktop's.
    #[cfg(target_family = "wasm")]
    fn application_items(this: PopupMenu, _window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        this.menu_with_icon(
            format!("{}…", i18n_sidebar(cx, "settings")),
            Icon::new(IconName::Settings2),
            Box::new(SettingsAction::Editor),
        )
        .menu_with_icon(
            i18n_sidebar(cx, "proto_settings"),
            Icon::new(IconName::SwatchBook),
            Box::new(SettingsAction::Protos),
        )
        .item(
            PopupMenuItem::new("GitHub")
                .icon(IconName::Github)
                .on_click(|_, _, cx| cx.open_url("https://github.com/vicanso/zedis")),
        )
        .separator()
    }
}

#[cfg(any(target_family = "wasm", test))]
const TITLE_ACCOUNT_BTN_ID: &str = "zedis-titlebar-account";

#[cfg(any(target_family = "wasm", test))]
fn account_menu_tooltip(cx: &App, account_name: Option<&str>) -> SharedString {
    let base = i18n_sidebar(cx, "account");
    let role = if account_is_read_only() {
        i18n_account(cx, "role_read_only")
    } else {
        i18n_account(cx, "role_full")
    };
    match account_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{base}: {name} · {role}").into(),
        None if account_is_read_only() => format!("{base} · {role}").into(),
        None => base,
    }
}

#[cfg(any(target_family = "wasm", test))]
fn render_account_menu(this: PopupMenu, _window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    this.menu_with_icon(
        format!("{}…", i18n_sidebar(cx, "account")),
        Icon::new(IconName::CircleUser),
        Box::new(MemuAction::Account),
    )
    .menu_with_icon(
        i18n_sidebar(cx, "sign_out"),
        Icon::new(IconName::Power),
        Box::new(MemuAction::SignOut),
    )
}

#[cfg(any(target_family = "wasm", test))]
fn account_menu_button(cx: &App, account_name: Option<&str>) -> impl IntoElement {
    let tooltip = account_menu_tooltip(cx, account_name);
    Button::new(TITLE_ACCOUNT_BTN_ID)
        .accessibility_label(tooltip.clone())
        .tooltip(tooltip)
        .icon(IconName::CircleUser)
        .small()
        .ghost()
        .dropdown_menu(render_account_menu)
        .anchor(Anchor::TopRight)
}

#[cfg(not(target_family = "wasm"))]
fn render_account_trigger(_cx: &App) -> Option<AnyElement> {
    None
}

#[cfg(target_family = "wasm")]
fn render_account_trigger(cx: &App) -> Option<AnyElement> {
    signed_in_to_bridge().then(|| account_menu_button(cx, page_account()).into_any_element())
}

fn sidebar_toggle_button(cx: &App) -> Button {
    let sidebar_collapsed = cx.global::<ZedisGlobalStore>().read(cx).sidebar_collapsed();
    let label = if sidebar_collapsed {
        i18n_sidebar(cx, "expand")
    } else {
        i18n_sidebar(cx, "collapse")
    };
    let tooltip = with_hot_key("toggle_sidebar", &label);
    Button::new(SIDEBAR_RAIL_TOGGLE_ID)
        .ghost()
        .small()
        .aria_expanded(!sidebar_collapsed)
        .icon(if sidebar_collapsed {
            IconName::PanelLeftOpen
        } else {
            IconName::PanelLeftClose
        })
        .tooltip(tooltip)
        .on_click(|_, _window, cx| toggle_sidebar_collapsed_and_save(cx))
}

/// The title bar's left slot on desktop: carries the sidebar toggle
/// while `flex_1` balances `right_actions` so the centered title stays centered.
#[cfg(not(target_family = "wasm"))]
fn left_slot(_window: &mut Window, cx: &mut App) -> Div {
    h_flex().flex_1().items_center().child(sidebar_toggle_button(cx))
}

/// The app mark, decoded once. The theme picks which of the two: the logo is
/// a bitmap and takes no tint, so a dark theme needs the light artwork.
#[cfg(target_family = "wasm")]
fn logo(dark: bool) -> Arc<Image> {
    use std::sync::OnceLock;
    static LIGHT_ART: OnceLock<Arc<Image>> = OnceLock::new();
    static DARK_ART: OnceLock<Arc<Image>> = OnceLock::new();
    let (slot, name) = if dark {
        (&LIGHT_ART, "icon-light.png")
    } else {
        (&DARK_ART, "icon.png")
    };
    slot.get_or_init(|| {
        let bytes = Assets::get(name).map(|item| item.data).unwrap_or_default();
        Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()))
    })
    .clone()
}

/// The browser's left slot, which carries the Home control and sidebar toggle.
///
/// On the desktop the Home control is the sidebar's top pill, and it stays
/// there. A browser tab has no window chrome of its own, so this bar is
/// nearly empty at its left edge — and an app mark at the top-left that
/// returns to the connection list is what a page in a tab is read as
/// meaning. Same command, same artwork, same wording, one place further up,
/// followed by the sidebar collapse/expand toggle.
///
/// Built like the sidebar's pill rather than as a `Button`, for two reasons
/// that turned out to be the same one: `ButtonIcon` takes an SVG `Icon` and
/// the app mark is a bitmap, and a `ghost` button's label is muted where
/// this is the one piece of branding the browser's chrome has. It reads at
/// full `foreground` there, exactly as it did in the sidebar.
///
/// Still a spacer as well: `flex_1` with the controls inside it keeps the three
/// slots equal, so the centred title does not drift.
#[cfg(target_family = "wasm")]
fn left_slot(window: &mut Window, cx: &mut App) -> Div {
    let is_home = cx.global::<ZedisGlobalStore>().read(cx).route() == Route::Home;
    let hover_bg = cx.theme().list_hover;
    let label_color = cx.theme().foreground;
    let mark = logo(cx.theme().is_dark());
    let tooltip = i18n_sidebar(cx, "home");
    // No left padding of its own: `TitleBar` already insets everything by
    // `TITLE_BAR_LEFT_PADDING` (12px off macOS), and adding to it put the app
    // mark 26px from the window edge — a gap wide enough to read as a missing
    // element. The pill's own inset is halved for the same reason; between
    // them the mark now starts at 14px, flush with the bar's own inset.
    h_flex()
        .flex_1()
        .items_center()
        .gap_1p5()
        .child(
            focus_button("title-bar-home", tooltip.clone(), window, cx)
                .justify_start()
                .gap_2()
                .px_1()
                .py_0p5()
                .rounded(cx.theme().radius)
                .when(!is_home, |this| this.hover(move |s| s.bg(hover_bg)))
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .child(img(mark).flex_none().size(rems(1.125)))
                .child(
                    Label::new("ZEDIS")
                        .text_sm()
                        .font_semibold()
                        .text_color(label_color)
                        .whitespace_nowrap(),
                )
                .on_click(move |_, _window, cx| {
                    // Already there: nothing to navigate to. The sidebar's pill
                    // answers a click on Home the same way.
                    if is_home {
                        return;
                    }
                    cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                        store.update(cx, |state, cx| {
                            state.go_to(Route::Home, cx);
                            state.clear_selected_server(cx);
                        });
                    });
                }),
        )
        .child(sidebar_toggle_button(cx))
}

impl Render for ZedisTitleBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // right actions container
        let right_actions = h_flex().flex_1().items_center().justify_end().px_2().gap_1().mr_1();

        // App-global: a newer release awaiting action shows a download chip here
        // (the title bar is always visible, so the update check can run on
        // startup regardless of route). While downloading it shows the percent.
        let update_version = cx.global::<ZedisGlobalStore>().read(cx).available_update_version();
        let download_progress = cx.global::<ZedisGlobalStore>().read(cx).download_percent();
        // True while re-checking on click — the chip shows a loading spinner.
        let update_checking = cx.global::<ZedisGlobalStore>().read(cx).update_checking();

        // Centered title: name · host:port · db N · [Prod] (last, solid badge).
        // Empty on Home / when no server is selected.
        let dark = cx.theme().is_dark();
        let muted = cx.theme().muted_foreground;
        let radius = cx.theme().radius;
        let mono: SharedString = get_mono_font_family().into();
        // Bar stays a soft tint (`prod_bg`); inner `[PROD]` chip uses the solid
        // magenta badge pair so it remains crisply defined against `prod_bg`.
        let (prod_bg, prod_fg) = prod_banner_colors(dark);
        let prod_chip = resolve_tag_chip(Some("magenta"), dark).unwrap_or((prod_fg, prod_bg));
        let server_info = Self::selected_server_info(cx);
        let is_prod = server_info.as_ref().is_some_and(|info| info.prod_label.is_some());
        let icon_color = if is_prod { prod_fg } else { muted };
        let meta_color = if is_prod { prod_fg.opacity(0.85) } else { muted };
        let center = h_flex()
            .min_w_0()
            .px_2()
            .items_center()
            .justify_center()
            .when_some(server_info, |this, info| {
                let full_tip = info.parts.tooltip;
                // Name + [host ·] db first; PROD trails as a solid risk pill matching
                // sidebar and status bar. Truncated fields stay legible at 960px
                // with full details preserved in the hover tooltip.
                let mut row = h_flex()
                    .id(TITLE_SERVER_IDENTITY_ID)
                    .test_support()
                    .max_w_full()
                    .min_w_0()
                    .items_center()
                    .gap_1p5()
                    .tooltip(move |window, cx| Tooltip::new(full_tip.clone()).build(window, cx))
                    .child(Icon::new(IconName::Database).small().text_color(icon_color))
                    .child(
                        Label::new(info.parts.primary)
                            .max_w(TITLE_SERVER_NAME_MAX_WIDTH)
                            .min_w_0()
                            .font_semibold()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                    .child(
                        Label::new(info.parts.secondary)
                            .max_w(TITLE_SERVER_HOST_MAX_WIDTH)
                            .min_w_0()
                            .text_xs()
                            .text_color(meta_color)
                            .font_family(mono.clone())
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    );
                if let Some(label) = info.prod_label {
                    row = row.child(
                        Tag::custom(prod_chip.0, prod_chip.1, prod_chip.0)
                            .small()
                            .flex_none()
                            .px_1p5()
                            .py_0p5()
                            .rounded(radius * 0.5)
                            .child(Label::new(label).text_xs().font_semibold().text_color(prod_chip.1)),
                    );
                }
                this.child(row)
            });

        // On Linux/FreeBSD the window keeps server-side decorations (the
        // `titlebar:` option in main.rs is cfg'd off there — see issue #106),
        // so the WM already draws minimize/maximize/close. gpui-component's
        // `TitleBar` appends its own control icons unconditionally on Linux,
        // which doubled them up — render a plain row with the same chrome
        // instead (no controls, no drag/double-click-zoom: the WM owns
        // those). When the compositor forces client-side decorations (e.g.
        // GNOME on Wayland has no SSD), keep `TitleBar`: its controls are the
        // only window controls the user gets there.
        let server_decorated = cfg!(any(target_os = "linux", target_os = "freebsd"))
            && matches!(window.window_decorations(), Decorations::Server);

        let right_actions = right_actions
            .when(update_version.is_some(), |this| {
                let v = update_version.clone().unwrap_or_default();
                let label = match download_progress {
                    Some(pct) => format!("{pct}%"),
                    None => format!("v{v}"),
                };
                let dismiss_tooltip = i18n_status_bar(cx, "update_dismiss");
                let prompt_open = cx.global::<ZedisGlobalStore>().read(cx).update_prompt_open();
                // Outlined, unlike the title bar's other buttons: it is the
                // one that says something is waiting, and a ghost button
                // read as part of the chrome. Stays selected while open.
                let chip = Button::new(update_prompt::UPDATE_CHIP_ID)
                    .outline()
                    .small()
                    .selected(prompt_open)
                    .aria_expanded(prompt_open)
                    .icon(IconName::Download)
                    .label(label)
                    // Spinner while the click re-checks; the answer opens
                    // the popover. Not disabled while downloading: a click
                    // then opens the popover on the progress.
                    .loading(update_checking)
                    .disabled(update_checking)
                    // Its tooltip would sit over its own popover.
                    .when(!prompt_open, |this| {
                        this.tooltip(i18n_status_bar(cx, "update_available"))
                    });
                this.child(
                    h_flex()
                        .items_center()
                        .gap_0p5()
                        .child(update_prompt(chip, cx))
                        // Sibling dismiss button (not nested inside the trigger
                        // button) so both controls are keyboard-reachable.
                        .when(download_progress.is_none(), |this| {
                            this.child(
                                Button::new("zedis-titlebar-update-dismiss")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .accessibility_label(dismiss_tooltip.clone())
                                    .tooltip(dismiss_tooltip)
                                    .on_click(|_, _window, cx| {
                                        cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                                            store.update(cx, |state, cx| state.set_available_update(None, cx));
                                        });
                                    }),
                            )
                        }),
                )
            })
            .children(render_account_trigger(cx))
            .child(
                Button::new("settings")
                    .accessibility_label(i18n_sidebar(cx, "settings_tooltip"))
                    .tooltip(i18n_sidebar(cx, "settings_tooltip"))
                    .icon(IconName::Settings2)
                    .small()
                    .ghost()
                    .dropdown_menu(Self::render_settings_menu)
                    .anchor(Anchor::TopRight),
            );

        // The left placeholder balances the right actions so `center` stays
        // centered in both containers below.
        if server_decorated {
            h_flex()
                .flex_shrink_0()
                .w_full()
                .h(TITLE_BAR_HEIGHT)
                // Non-macOS `TITLE_BAR_LEFT_PADDING` (private to the
                // component) — keeps the row aligned with the TitleBar branch.
                .pl_3()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(cx.theme().title_bar_border)
                .bg(cx.theme().tokens.title_bar)
                .when(is_prod, |this| this.bg(prod_bg).border_t_2().border_color(prod_fg))
                .child(left_slot(window, cx))
                .child(center)
                .child(right_actions)
                .into_any_element()
        } else {
            TitleBar::new()
                .when(is_prod, |this| this.bg(prod_bg).border_t_2().border_color(prod_fg))
                .child(left_slot(window, cx))
                .child(center)
                .child(right_actions)
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SIDEBAR_RAIL_TOGGLE_ID, TITLE_SERVER_IDENTITY_ID, ZedisTitleBar, title_parts};
    use crate::connection::{RedisServer, get_servers, set_servers_cache};
    use crate::states::{ZedisGlobalStore, i18n_sidebar};
    use crate::test_support::{hold_the_server_list, init_ui};
    use gpui::{AppContext, Role, TestAppContext, px, size};
    use gpui_kit::component::{Root, TITLE_BAR_HEIGHT, Theme, ThemeMode};
    use gpui_kit::test::TestWindowExt;

    #[test]
    fn title_parts_omits_duplicate_host_and_keeps_full_tooltip() {
        let exact_host = title_parts("127.0.0.1", "127.0.0.1", 6379, 0, None);
        assert_eq!(exact_host.primary.as_ref(), "127.0.0.1");
        assert_eq!(exact_host.secondary.as_ref(), "db 0");
        assert_eq!(exact_host.tooltip.as_ref(), "127.0.0.1 · 127.0.0.1:6379 · db 0");

        let trimmed_case_host = title_parts("  REDIS.EXAMPLE.COM  ", "redis.example.com", 6379, 2, None);
        assert_eq!(trimmed_case_host.primary.as_ref(), "REDIS.EXAMPLE.COM");
        assert_eq!(trimmed_case_host.secondary.as_ref(), "db 2");
        assert_eq!(
            trimmed_case_host.tooltip.as_ref(),
            "REDIS.EXAMPLE.COM · redis.example.com:6379 · db 2"
        );

        let trimmed_host_port = title_parts(" 10.0.0.5:6379 ", " 10.0.0.5 ", 6379, 1, None);
        assert_eq!(trimmed_host_port.primary.as_ref(), "10.0.0.5:6379");
        assert_eq!(trimmed_host_port.secondary.as_ref(), "db 1");
        assert_eq!(
            trimmed_host_port.tooltip.as_ref(),
            "10.0.0.5:6379 · 10.0.0.5:6379 · db 1"
        );

        let case_host_port = title_parts("CACHE.LOCAL:6379", "cache.local", 6379, 4, None);
        assert_eq!(case_host_port.secondary.as_ref(), "db 4");

        let bracketed_ipv6 = title_parts("[::1]:6379", "::1", 6379, 0, None);
        assert_eq!(bracketed_ipv6.secondary.as_ref(), "db 0");
    }

    #[test]
    fn title_parts_keeps_address_for_custom_names_different_ports_and_prod() {
        let different_port = title_parts("127.0.0.1:6380", "127.0.0.1", 6379, 0, None);
        assert_eq!(different_port.primary.as_ref(), "127.0.0.1:6380");
        assert_eq!(different_port.secondary.as_ref(), "127.0.0.1:6379 · db 0");
        assert_eq!(
            different_port.tooltip.as_ref(),
            "127.0.0.1:6380 · 127.0.0.1:6379 · db 0"
        );

        let custom_prod = title_parts("prod-cache", "10.0.0.1", 6379, 3, Some("PROD"));
        assert_eq!(custom_prod.primary.as_ref(), "prod-cache");
        assert_eq!(custom_prod.secondary.as_ref(), "10.0.0.1:6379 · db 3");
        assert_eq!(custom_prod.tooltip.as_ref(), "prod-cache · 10.0.0.1:6379 · db 3 · PROD");

        let host_named_prod = title_parts("10.0.0.1", "10.0.0.1", 6379, 0, Some("PROD"));
        assert_eq!(host_named_prod.primary.as_ref(), "10.0.0.1");
        assert_eq!(host_named_prod.secondary.as_ref(), "db 0");
        assert_eq!(
            host_named_prod.tooltip.as_ref(),
            "10.0.0.1 · 10.0.0.1:6379 · db 0 · PROD"
        );
    }

    #[gpui::test]
    fn title_bar_deduplicates_matching_host_and_preserves_prod_tag(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        set_servers_cache(vec![
            RedisServer {
                id: "local-host".to_string(),
                name: "127.0.0.1".to_string(),
                host: "127.0.0.1".to_string(),
                port: 6379,
                ..Default::default()
            },
            RedisServer {
                id: "prod-custom".to_string(),
                name: "prod-cache".to_string(),
                host: "10.0.0.1".to_string(),
                port: 6379,
                tag: Some("PROD".to_string()),
                tag_color: Some("magenta".to_string()),
                ..Default::default()
            },
        ]);

        let handle = cx.open_window(size(px(1100.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisTitleBar::new(window, cx));
            Root::new(view, window, cx)
        });
        let window_handle: gpui::AnyWindowHandle = handle.into();

        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.connect_server("local-host".into(), 0, cx));
        });
        cx.run_until_parked();
        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            let labels: Vec<String> = window
                .within(TITLE_SERVER_IDENTITY_ID)
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|node| node.value().map(str::to_string))
                .collect();
            assert_eq!(labels, vec!["127.0.0.1", "db 0"]);
        })
        .expect("the window is open");

        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.connect_server("prod-custom".into(), 2, cx));
        });
        cx.run_until_parked();
        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            let labels: Vec<String> = window
                .within(TITLE_SERVER_IDENTITY_ID)
                .find_all_by_role(Role::Label)
                .into_iter()
                .filter_map(|node| node.value().map(str::to_string))
                .collect();
            assert_eq!(labels, vec!["prod-cache", "10.0.0.1:6379 · db 2", "PROD"]);
        })
        .expect("the window is open");

        set_servers_cache(before);
    }

    #[gpui::test]
    fn github_moved_from_title_bar_into_settings_menu(cx: &mut TestAppContext) {
        init_ui(cx);
        let handle = cx.open_window(size(px(1100.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisTitleBar::new(window, cx));
            Root::new(view, window, cx)
        });
        let window_handle: gpui::AnyWindowHandle = handle.into();

        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("github").is_none());
            assert!(window.try_find("settings").is_some());
            window.click("settings", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            let menu_labels: Vec<String> = window
                .within("popup-menu")
                .find_all_by_role(Role::MenuItem)
                .into_iter()
                .filter_map(|node| node.label().map(str::to_string))
                .collect();
            assert!(
                menu_labels.iter().any(|label| label == "GitHub"),
                "expected GitHub item in settings menu, got {menu_labels:?}"
            );
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn settings_menu_displays_shortcuts_for_all_global_overlay_actions(cx: &mut TestAppContext) {
        use crate::helpers::new_hot_keys;
        use gpui_kit::base::test_support::texts;

        init_ui(cx);
        cx.update(|cx| {
            let bindings = new_hot_keys(cx);
            cx.bind_keys(bindings);
        });
        let handle = cx.open_window(size(px(1100.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisTitleBar::new(window, cx));
            Root::new(view, window, cx)
        });
        let window_handle: gpui::AnyWindowHandle = handle.into();

        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("settings", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            let menu_texts: Vec<String> = texts(window).into_iter().map(|t| t.text().to_string()).collect();
            let expected_multi = if cfg!(target_os = "macos") {
                "⇧⌘F"
            } else {
                "Ctrl+Shift+F"
            };
            let expected_palette = if cfg!(target_os = "macos") { "⌘K" } else { "Ctrl+K" };
            let expected_shortcuts = if cfg!(target_os = "macos") { "⌘/" } else { "Ctrl+/" };
            let expected_settings_kbd = if cfg!(target_os = "macos") { "⌘," } else { "Ctrl+," };
            for expected in [
                expected_palette,
                expected_multi,
                expected_shortcuts,
                expected_settings_kbd,
            ] {
                assert!(
                    menu_texts.iter().any(|text| text == expected),
                    "expected shortcut {expected:?} in settings menu, got {menu_texts:?}"
                );
            }
            let menu_labels: Vec<String> = window
                .within("popup-menu")
                .find_all_by_role(Role::MenuItem)
                .into_iter()
                .filter_map(|node| node.label().map(str::to_string))
                .collect();
            let plain_settings = i18n_sidebar(cx, "settings").to_string();
            let ellipsized_settings = format!("{plain_settings}…");
            let protos_label = format!("{}…", i18n_sidebar(cx, "proto_settings"));
            assert!(
                menu_labels.iter().any(|text| text == &ellipsized_settings),
                "expected flattened {ellipsized_settings:?} in gear menu, got {menu_labels:?}"
            );
            assert!(
                menu_labels.iter().any(|text| text == &protos_label),
                "expected flattened {protos_label:?} in gear menu, got {menu_labels:?}"
            );
            assert!(
                !menu_labels.iter().any(|text| text == &plain_settings),
                "nested {plain_settings:?} submenu must be flattened, got {menu_labels:?}"
            );
            #[cfg(not(target_family = "wasm"))]
            {
                let scripts_label = format!("{}…", i18n_sidebar(cx, "script_settings"));
                assert!(
                    menu_labels.iter().any(|text| text == &scripts_label),
                    "expected flattened {scripts_label:?} in gear menu, got {menu_labels:?}"
                );
            }
        })
        .expect("the window is open");
    }

    #[gpui::test]
    fn sidebar_toggle_in_title_bar_keeps_one_anchor_and_supports_keyboard(cx: &mut TestAppContext) {
        use crate::helpers::with_hot_key;

        init_ui(cx);
        let handle = cx.open_window(size(px(1100.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisTitleBar::new(window, cx));
            Root::new(view, window, cx)
        });
        let window_handle: gpui::AnyWindowHandle = handle.into();

        let anchor = |cx: &mut TestAppContext| {
            cx.update_window(window_handle, |_, window, cx| {
                window.render_frame(cx);
                let toggle = window.find(SIDEBAR_RAIL_TOGGLE_ID);
                let bounds = toggle.bounds();
                (
                    bounds.center().x,
                    bounds.center().y,
                    toggle.expanded(),
                    toggle.label().map(str::to_string),
                )
            })
            .expect("the window is open")
        };

        let (expanded_x, expanded_y, expanded_state, expanded_label) = anchor(cx);
        assert_eq!(expanded_state, Some(true));
        let expected_collapse = with_hot_key("toggle_sidebar", &cx.read(|cx| i18n_sidebar(cx, "collapse")));
        assert_eq!(expanded_label.as_deref(), Some(expected_collapse.as_str()));

        cx.update_window(window_handle, |_, window, cx| {
            window.click(SIDEBAR_RAIL_TOGGLE_ID, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).sidebar_collapsed()));

        let (rail_x, rail_y, rail_state, rail_label) = anchor(cx);
        assert_eq!(rail_state, Some(false));
        let expected_expand = with_hot_key("toggle_sidebar", &cx.read(|cx| i18n_sidebar(cx, "expand")));
        assert_eq!(rail_label.as_deref(), Some(expected_expand.as_str()));
        assert!(
            (expanded_x - rail_x).abs() <= px(0.5) && (expanded_y - rail_y).abs() <= px(0.5),
            "expanded ({expanded_x:?}, {expanded_y:?}) vs rail ({rail_x:?}, {rail_y:?})"
        );

        cx.update_window(window_handle, |_, window, cx| {
            window.render_frame(cx);
            for _ in 0..16 {
                if window.find(SIDEBAR_RAIL_TOGGLE_ID).focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
            }
            assert_eq!(window.find(SIDEBAR_RAIL_TOGGLE_ID).focused(), Some(true));
            window.press("enter", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
        assert!(!cx.read(|cx| cx.global::<ZedisGlobalStore>().read(cx).sidebar_collapsed()));
    }

    #[gpui::test]
    fn sidebar_toggle_fits_unclipped_across_themes_min_width_and_large_font(cx: &mut TestAppContext) {
        init_ui(cx);
        let _list = hold_the_server_list();
        let before = get_servers().unwrap_or_default();
        set_servers_cache(vec![RedisServer {
            id: "prod-custom".to_string(),
            name: "prod-cache".to_string(),
            host: "10.0.0.1".to_string(),
            port: 6379,
            tag: Some("PROD".to_string()),
            tag_color: Some("magenta".to_string()),
            ..Default::default()
        }]);

        let handle = cx.open_window(size(px(960.), px(600.)), |window, cx| {
            let view = cx.new(|cx| ZedisTitleBar::new(window, cx));
            Root::new(view, window, cx)
        });
        let window_handle: gpui::AnyWindowHandle = handle.into();

        cx.update(|cx| {
            cx.global::<ZedisGlobalStore>()
                .clone()
                .update(cx, |state, cx| state.connect_server("prod-custom".into(), 2, cx));
        });
        cx.run_until_parked();

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            cx.update(|cx| Theme::change(mode, None, cx));
            for rem in [px(14.), px(18.)] {
                cx.update_window(window_handle, |_, window, cx| {
                    window.set_rem_size(rem);
                    window.render_frame(cx);
                    let toggle = window.find(SIDEBAR_RAIL_TOGGLE_ID).bounds();
                    let identity = window.find(TITLE_SERVER_IDENTITY_ID).bounds();
                    let ring = px(3.);
                    assert!(
                        toggle.left() >= ring,
                        "left edge clips focus ring ({mode:?}, {rem:?}): {toggle:?}"
                    );
                    assert!(
                        toggle.top() >= ring,
                        "top edge clips focus ring ({mode:?}, {rem:?}): {toggle:?}"
                    );
                    assert!(
                        TITLE_BAR_HEIGHT - toggle.bottom() >= ring,
                        "bottom edge clips focus ring ({mode:?}, {rem:?}): {toggle:?}"
                    );
                    assert!(
                        toggle.right() < identity.left(),
                        "toggle {toggle:?} overlaps identity {identity:?} ({mode:?}, {rem:?})"
                    );
                })
                .expect("the window is open");
            }
        }

        set_servers_cache(before);
    }

    #[gpui::test]
    fn web_account_trigger_shows_user_role_and_opens_account_menu(cx: &mut TestAppContext) {
        use super::{TITLE_ACCOUNT_BTN_ID, account_menu_button, account_menu_tooltip};
        use crate::states::pretend_account_read_only;
        use gpui::{Context, IntoElement, Render, Window, div, prelude::*};

        init_ui(cx);
        pretend_account_read_only(false);
        let full_tip = cx.read(|cx| account_menu_tooltip(cx, Some("alice")));
        assert!(full_tip.contains("alice"), "{full_tip}");
        assert!(full_tip.contains("Full access"), "{full_tip}");

        pretend_account_read_only(true);
        let ro_tip = cx.read(|cx| account_menu_tooltip(cx, Some("guest")));
        assert!(ro_tip.contains("guest"), "{ro_tip}");
        assert!(ro_tip.contains("Read-only"), "{ro_tip}");
        pretend_account_read_only(false);

        struct TriggerHost;
        impl Render for TriggerHost {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w_full()
                    .flex()
                    .justify_end()
                    .p_2()
                    .child(account_menu_button(cx, Some("alice")))
            }
        }

        let handle = cx.open_window(size(px(480.), px(320.)), |window, cx| {
            let host = cx.new(|_| TriggerHost);
            Root::new(host, window, cx)
        });
        let any: gpui::AnyWindowHandle = handle.into();
        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(TITLE_ACCOUNT_BTN_ID).is_some());
            window.click(TITLE_ACCOUNT_BTN_ID, cx);
        })
        .expect("click CircleUser button");
        cx.run_until_parked();

        cx.update_window(any, |_, window, cx| {
            window.render_frame(cx);
            let menu_labels: Vec<String> = window
                .within("popup-menu")
                .find_all_by_role(Role::MenuItem)
                .into_iter()
                .filter_map(|node| node.label().map(str::to_string))
                .collect();
            let account_label = format!("{}…", i18n_sidebar(cx, "account"));
            let sign_out_label = i18n_sidebar(cx, "sign_out").to_string();
            assert!(menu_labels.contains(&account_label), "{menu_labels:?}");
            assert!(menu_labels.contains(&sign_out_label), "{menu_labels:?}");
        })
        .expect("account popup menu open");
    }
}
