//! The Zedis desktop application, as a library.
//!
//! The binary next to this file is a five-line shim. The split exists so the
//! view and state layers — 63k lines of them — can be compiled into the
//! browser build as well, which a `[[bin]]`-only crate could never allow
//! (ADR 9).

// `run` is the desktop's `main`: the file logger, the single-instance socket,
// the tray, the menus and the database recovery window. The browser has its
// own entry in `zedis-web` and calls `launch` (ADR 9).
#[cfg(not(target_family = "wasm"))]
use crate::connection::install_crypto_provider;
use crate::connection::sign_out_of_bridge;
// The GPUI Fast build (`gpui-fast`): gpui-kit re-exports the Fast engine,
// and the kit under the name `gpui` is what makes every `gpui::…` path in
// this crate, and what GPUI's macros expand to, name the engine the
// components are built on. Without the feature `gpui` is the `gpui-pre`
// dependency, as it always was.
#[cfg(not(any(feature = "gpui-pre", feature = "gpui-fast")))]
compile_error!("enable either `gpui-pre` (default) or `gpui-fast`");

#[cfg(feature = "gpui-fast")]
extern crate gpui_kit as gpui;

#[cfg(all(feature = "gpui-fast", target_family = "wasm"))]
compile_error!("`gpui-fast` is a desktop build: zedis-web names the default engine's web platform");

use crate::connection::get_server;
#[cfg(not(target_family = "wasm"))]
use crate::connection::get_servers;
use crate::db::{LuaScriptManager, ProtoManager, ViewAsRuleManager};
#[cfg(not(target_family = "wasm"))]
use crate::db::{ScriptManager, init_database, open_failure_kind};
#[cfg(not(target_family = "wasm"))]
use crate::dialogs::evaluate_whats_new_on_launch;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{
    BuildVariant, CrashContext, InstanceMessage, InstanceRole, ToggleSidebar, UpdateAction, WorkspaceTabAction,
    claim_instance, get_or_create_config_dir, init_logger, install_panic_hook, instance_messages, is_app_store_build,
    logs_dir, platform_info, post_instance_message, register_editing_rules, register_extra_languages, release_instance,
    set_configured_proxy, take_instance_server, take_pending_crash,
};
use crate::helpers::{
    MemuAction, MultiSearchAction, PaletteAction, RecentKeysAction, ShortcutsAction, apply_editor_font_size,
    apply_font_fallbacks, apply_fonts, load_keybinding_overrides, new_hot_keys, set_datetime_prefs,
    take_config_recoveries, with_app_identity,
};
#[cfg(not(target_family = "wasm"))]
use crate::states::update_app_state_and_save_quiet;
use crate::states::{
    GlobalEvent, NotificationAction, Route, ServerView, ZedisAppState, ZedisGlobalStore, flush_app_state_on_quit,
};
use crate::views::open_about_window;
use gpui::{App, WindowBounds, WindowOptions, prelude::*, px};
#[cfg(not(target_family = "wasm"))]
use gpui::{Bounds, Menu, MenuItem, OsAction, size};
#[cfg(not(target_family = "wasm"))]
use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
// Only the custom-drawn title bar path uses this (Linux/FreeBSD keep
// server-side decorations — see the cfg at the open_window call).
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
use gpui::TitlebarOptions;
use gpui_kit::component::Root;
#[cfg(not(target_family = "wasm"))]
use sys_locale::get_locale;
use tracing::{error, info, warn};

// Pointed at the empty `locales_stub/` so the macro embeds no translations at
// compile time; the lazy backend from `i18n_loader::runtime_backend` inflates
// a locale on its first `t!` lookup (desktop: rust-embed; browser: a fetch
// from `/locales/<lang>.toml`). See `src/i18n_loader.rs`.
rust_i18n::i18n!(
    "locales_stub",
    fallback = "en",
    backend = crate::i18n_loader::runtime_backend()
);

pub mod assets;
pub mod components;
pub mod connection;
pub mod constants;
pub mod db;
pub mod dialogs;
pub mod error;
pub mod helpers;
pub mod i18n_loader;
pub mod root;
pub mod startup;
pub mod states;
#[cfg(test)]
mod test_support;
// An OS allow-list would follow the build into the browser ("not linux"), so
// the family gate is the outer one — the same shape the `tray-icon`
// dependency carries in Cargo.toml.
#[cfg(all(not(target_family = "wasm"), not(target_os = "linux")))]
pub mod tray;
pub mod views;
#[cfg(target_family = "wasm")]
pub mod web_fetch;
pub mod window_setup;
#[cfg(not(target_family = "wasm"))]
use crate::dialogs::*;
#[cfg(not(target_family = "wasm"))]
use crate::helpers::{DiagnosticsAction, EditorAction, WindowAction, ZoomAction};
use crate::root::*;
use crate::startup::*;
#[cfg(not(target_family = "wasm"))]
use crate::states::SettingsAction;
use crate::window_setup::*;

/// Everything `main` does. Lives here so the views and states above it
/// are reachable from another crate — the browser build needs them, and a
/// binary crate cannot be depended on (ADR 9).
#[cfg(not(target_family = "wasm"))]
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Held for the whole run so the non-blocking file logger keeps flushing.
    let _log_guard = init_logger()?;
    // Crash context first, before anything that can panic: release builds
    // abort on panic, so the report the hook writes is the only trace left.
    let info = platform_info();
    let os = info.os_label();
    let arch = info.architecture;
    install_panic_hook(CrashContext {
        version: VERSION,
        git_sha: GIT_SHA,
        renderer: BuildVariant::current().renderer(),
        os: os.clone(),
        arch: arch.clone(),
    });
    // Before anything can dial: the first TLS connection — a `rediss://`
    // server, the update check — panics without a provider (see the fn).
    install_crypto_provider();
    let config_dir = if let Ok(dir) = get_or_create_config_dir() {
        dir.to_string_lossy().to_string()
    } else {
        "--".to_string()
    };
    info!(
        version = VERSION,
        git_sha = GIT_SHA,
        renderer = BuildVariant::current().renderer(),
        os,
        arch,
        config_dir,
        is_app_store_build = is_app_store_build(),
        sys_locale = ?get_locale(),
        "zedis launch"
    );
    if is_smoke_test() {
        // Smoke watchdog: in the 0.4.5/0.4.6 Windows failure mode (hidden
        // window never receives WM_PAINT) no frame ever paints, so the
        // success hook below never fires — turn that hang into a distinct
        // failing exit code instead of a stuck CI job.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(30));
            eprintln!("ZEDIS_SMOKE_TIMEOUT: no frame painted within 30s");
            std::process::exit(2);
        });
    }
    // Register tree-sitter languages we want the code editor to
    // highlight beyond the JSON-only default. Today this is just Lua
    // (Functions / EVAL editors); add others by extending the helper.
    register_extra_languages();
    init_embedded_commands();
    // The Fast build takes its platform from the kit, which hands out the
    // one that belongs to its engine.
    #[cfg(not(feature = "gpui-fast"))]
    let app = gpui_platform::application().with_assets(assets::Assets);
    #[cfg(feature = "gpui-fast")]
    let app = gpui_kit::platform::application().with_assets(assets::Assets);
    // redis:// links: macOS delivers them as Apple Events through the
    // registered scheme (`osx_url_schemes`) — possibly before the window
    // exists, so they queue for `launch`. The other platforms start a second
    // process with the link as an argument, which hands it off the same way.
    app.on_open_urls(|urls| post_instance_message(InstanceMessage { urls }));
    let app_state = ZedisAppState::try_new().unwrap_or_else(|e| {
        error!(error = %e, "zedis.toml could not be loaded; starting with defaults");
        ZedisAppState::new()
    });
    if let Err(e) = get_servers() {
        error!(error = %e, "get servers fail",);
    }
    // One Zedis per profile: a second launch hands its arguments (a
    // redis:// link, or nothing — "bring the window up") to the running
    // instance and exits, instead of tripping over the database lock.
    if claim_instance(&InstanceMessage { urls: cli_redis_urls() }) == InstanceRole::Forwarded {
        return Ok(());
    }
    if let Err(e) = init_database() {
        let failure = open_failure_kind(&e);
        error!(error = %e, failure = ?failure, "init database failed; showing the recovery window");
        // Don't start a half-broken instance (the DB is required for tags /
        // history / proto / script / Lua). The window explains the cause and,
        // for a damaged or too-new file, offers to move it aside and rebuild.
        app.run(move |cx| {
            gpui_kit::component::init(cx);
            // Match the user's chosen mode, or the OS appearance, so the error
            // window isn't a jarring light flash on a dark system.
            apply_startup_theme(None, app_state.theme(), cx);
            cx.activate(true);
            let bounds = Bounds::centered(None, size(px(540.), px(300.)), cx);
            let opened = cx.open_window(
                with_app_identity(WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(440.), px(240.))),
                    ..Default::default()
                }),
                move |window, cx| {
                    window.on_window_should_close(cx, |_window, cx| {
                        cx.quit();
                        true
                    });
                    let view = cx.new(|_| DatabaseErrorView::new(failure, app_state));
                    cx.new(|cx| apply_font_fallbacks(Root::new(view, window, cx)))
                },
            );
            cx.spawn(async move |cx| {
                if let Err(err) = opened.await {
                    error!(error = %err, "failed to open database recovery window");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
        return Ok(());
    }
    init_caches();
    app.run(move |cx| {
        // This must be called before using any GPUI Component features.
        gpui_kit::component::init(cx);
        // Editing rules (auto-close pairs, smart indent) for the languages
        // registered above; `init` installs the provider they hang off.
        register_editing_rules(cx);
        launch(cx, app_state);
    });
    Ok(())
}

/// Hand the embedded command metadata to the connection crate — it has no
/// access to the app's asset bundle (see command.rs). Both entry points call
/// this before anything can build a command. In the browser the file is not
/// embedded; [`fetch_commands_json`] loads it after the first frame.
pub fn init_embedded_commands() {
    if let Some(file) = assets::Assets::get("commands.json") {
        crate::connection::init_commands_json(file.data.to_vec());
    }
}

#[cfg(not(target_family = "wasm"))]
fn register_embedded_mono_fonts(cx: &mut App) {
    let fonts = ["fonts/JetBrainsMono-Regular.ttf", "fonts/JetBrainsMono-Bold.ttf"]
        .into_iter()
        .filter_map(|p| assets::Assets::get(p).map(|f| f.data))
        .collect();
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        error!(error = %e, "failed to register bundled fonts");
    }
}

/// The large files the app reads after startup: the JetBrains Mono faces,
/// from the binary. (The command docs are in it too, and were handed over by
/// [`init_embedded_commands`].)
#[cfg(not(target_family = "wasm"))]
fn load_large_assets(cx: &mut App) {
    register_embedded_mono_fonts(cx);
}

/// In the browser they are fetched, the command docs with them.
#[cfg(target_family = "wasm")]
fn load_large_assets(cx: &mut App) {
    fetch_mono_fonts(cx);
    fetch_commands_json(cx);
}

/// Pull both JetBrains faces, then register them together so Regular/Bold
/// land in the same `add_fonts` call. A missing file is skipped; an empty
/// result leaves the fallback family in place.
#[cfg(target_family = "wasm")]
fn fetch_mono_fonts(cx: &App) {
    use std::borrow::Cow;
    use std::sync::{Arc, Mutex};

    let collected = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let pending = Arc::new(Mutex::new(2_u8));
    for name in ["JetBrainsMono-Regular.ttf", "JetBrainsMono-Bold.ttf"] {
        let collected = collected.clone();
        let pending = pending.clone();
        web_fetch::get_bytes(cx, &format!("fonts/{name}"), move |cx, bytes| {
            if let Some(bytes) = bytes {
                collected.lock().unwrap_or_else(|p| p.into_inner()).push(bytes);
            } else {
                warn!(name, "JetBrains Mono face could not be fetched");
            }
            let left = {
                let mut n = pending.lock().unwrap_or_else(|p| p.into_inner());
                *n = n.saturating_sub(1);
                *n
            };
            if left > 0 {
                return;
            }
            let fonts = std::mem::take(&mut *collected.lock().unwrap_or_else(|p| p.into_inner()));
            if fonts.is_empty() {
                return;
            }
            let cows: Vec<Cow<'static, [u8]>> = fonts.into_iter().map(Cow::Owned).collect();
            if let Err(e) = cx.text_system().add_fonts(cows) {
                error!(error = %e, "failed to register fetched mono fonts");
            }
            cx.refresh_windows();
        });
    }
}

#[cfg(target_family = "wasm")]
fn fetch_commands_json(cx: &App) {
    web_fetch::get_bytes(cx, "assets/commands.json", |cx, bytes| match bytes {
        Some(bytes) => {
            crate::connection::init_commands_json(bytes);
            cx.refresh_windows();
        }
        None => warn!("commands.json could not be fetched"),
    });
}

/// A second launch reached the running instance: bring the window up and
/// open its link, if it carried one.
#[cfg(not(target_family = "wasm"))]
fn activate_from_instance(message: InstanceMessage, cx: &mut App) {
    cx.activate(true);
    for handle in cx.windows() {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
    }
    if !message.urls.is_empty() {
        open_redis_urls(message.urls, cx);
    }
}

/// Fills the in-memory proto / script / Lua caches from the local database.
/// Runs synchronously before the window opens — they back the proto/script/
/// Lua editor tables, and loading them in a post-window background task (the
/// old placement) raced: an editor restored as the startup route read an
/// empty cache and showed no rows until the view was recreated.
pub fn init_caches() {
    // Proto viewers: off disk on the desktop; in a page, the rows the page
    // data put in the store before this ran.
    if let Err(e) = ProtoManager::init() {
        error!(error = %e, "init protos fail");
    }
    // Script viewers run as processes — the browser build has none (ADR 9).
    #[cfg(not(target_family = "wasm"))]
    if let Err(e) = ScriptManager::init() {
        error!(error = %e, "init script viewers fail");
    }
    if let Err(e) = LuaScriptManager::init() {
        error!(error = %e, "init lua scripts fail");
    }
    if let Err(e) = ViewAsRuleManager::init() {
        error!(error = %e, "init view-as rules fail");
    }
}

/// The normal startup once the local database is usable: theme, fonts, global
/// store, menus, hot keys, and the main window. Called from `main` directly,
/// or from the database recovery window after a successful rebuild — so it
/// must not assume anything about which windows already exist.
pub fn launch(cx: &mut App, app_state: ZedisAppState) {
    // Register the bundled JetBrains Mono faces (assets/fonts/*.ttf) so the
    // monospace family (`get_mono_font_family()`) renders real Regular / Bold
    // weights on every platform instead of leaning on whatever the OS ships
    // — see the "Bold needs a concrete font family" gotcha in CLAUDE.md.
    // The browser fetches those files after the first frame: they are ~0.5 MiB
    // uncompressed and would sit in the wasm (no zstd inflater there).
    load_large_assets(cx);
    // Register the embedded color themes so they appear in the theme menu.
    assets::register_themes(cx);

    cx.activate(true);
    let (window_bounds, maximized) = resolve_window_bounds(&app_state, cx);
    info!(bounds = ?window_bounds, maximized, "resolved window bounds");
    let app_state = cx.new(|_| app_state);
    let app_store = ZedisGlobalStore::new(app_state);
    // Fonts first: `apply_fonts` records the families and writes them into
    // the light / dark theme slots as well as the live theme, so the theme
    // application below keeps them (a named theme puts them back itself).
    {
        let (ui_font, mono_font, editor_font_size) = {
            let store = app_store.read(cx);
            (
                store.ui_font_family(),
                store.mono_font_family(),
                store.editor_font_size_px(),
            )
        };
        apply_fonts(cx, ui_font.as_deref(), mono_font.as_deref());
        apply_editor_font_size(cx, editor_font_size);
    }
    // A saved named theme wins; otherwise the Light / Dark / System mode.
    let (saved_theme_name, saved_mode) = {
        let store = app_store.read(cx);
        (store.theme_name(), store.theme())
    };
    apply_startup_theme(saved_theme_name.as_deref(), saved_mode, cx);
    place_notifications(cx);
    cx.set_global(app_store);
    // From here on every exit path flushes the state on the way out; nothing
    // else needs to remember to.
    flush_app_state_on_quit(cx);
    // Mirror the persisted proxy setting into helpers::proxy before the
    // startup update check fires — its HTTP runs on background threads
    // that can't read the store.
    {
        #[cfg(not(target_family = "wasm"))]
        {
            let proxy = cx.global::<ZedisGlobalStore>().read(cx).http_proxy();
            set_configured_proxy(&proxy);
        }
        let store = cx.global::<ZedisGlobalStore>().read(cx);
        set_datetime_prefs(store.time_zone(), &store.date_format());
    }
    #[cfg(all(not(target_family = "wasm"), not(target_os = "linux")))]
    {
        let tray_enabled = cx.global::<ZedisGlobalStore>().read(cx).tray_enabled();
        if tray_enabled {
            tray::init_tray(cx);
        }
    }
    // The user's `keybindings.toml` overrides must be in place before the
    // keymap is bound — there is no rebinding later.
    let overridden = load_keybinding_overrides();
    if overridden > 0 {
        info!(overridden, "keybinding overrides loaded");
    }
    cx.bind_keys(new_hot_keys(cx));
    cx.on_action(|e: &MemuAction, cx: &mut App| match e {
        MemuAction::Quit => {
            cx.quit();
        }
        MemuAction::About => {
            open_about_window(cx);
        }
        MemuAction::NewConnection => {
            let store = cx.global::<ZedisGlobalStore>().clone();
            store.update(cx, |state, cx| state.new_server(cx));
        }
        // The app menu's standard trio. Menus are the Mac's; elsewhere the
        // actions are never offered.
        MemuAction::Hide => {
            #[cfg(target_os = "macos")]
            cx.hide();
        }
        MemuAction::HideOthers => {
            #[cfg(target_os = "macos")]
            cx.hide_other_apps();
        }
        MemuAction::ShowAll => {
            #[cfg(target_os = "macos")]
            cx.unhide_other_apps();
        }
        MemuAction::Close => {
            // ⌘W / Ctrl+W mirrors the red close button: on macOS it hides
            // the app (see on_window_should_close); elsewhere it closes the
            // active window (which quits the app when it's the last one).
            #[cfg(target_os = "macos")]
            cx.hide();
            #[cfg(not(target_os = "macos"))]
            if let Some(window) = cx.active_window() {
                let _ = window.update(cx, |_, window, _cx| window.remove_window());
            }
        }
        // A dialog over the page, opened by the root, which has the window.
        MemuAction::Account => {}
        MemuAction::SignOut => {
            // The transport sends the page back to its sign-in form itself,
            // so only a failure has anything left to say here: the login is
            // still good, and a menu item that seemed to do nothing would
            // leave the user thinking it was not.
            cx.spawn(async move |cx| {
                if let Err(e) = sign_out_of_bridge().await {
                    error!(error = %e, "sign out failed");
                    cx.update_global::<ZedisGlobalStore, ()>(|store, cx| {
                        let locale = store.read(cx).locale().to_string();
                        let message = rust_i18n::t!("sidebar.sign_out_failed", error = e.to_string(), locale = &locale);
                        store.update(cx, |_state, cx| {
                            cx.emit(GlobalEvent::Notification(NotificationAction::new_error(
                                message.to_string().into(),
                            )));
                        });
                    });
                }
            })
            .detach();
        }
        MemuAction::OpenLogs => open_logs_folder(cx),
    });
    #[cfg(not(target_family = "wasm"))]
    cx.set_menus(app_menus());

    #[cfg(not(target_family = "wasm"))]
    install_host_key_prompt(cx);

    // Hand-offs from a second launch and redis:// links from the OS both
    // queue in the instance inbox; drain it here, on the foreground.
    #[cfg(not(target_family = "wasm"))]
    {
        if let Some(server) = take_instance_server() {
            server.serve(post_instance_message);
        }
        let inbox = instance_messages();
        cx.spawn(async move |cx| {
            while let Ok(message) = inbox.recv().await {
                cx.update(|cx| activate_from_instance(message, cx));
            }
        })
        .detach();
        cx.on_app_quit(|_cx| async { release_instance() }).detach();
    }

    cx.open_window(
        with_app_identity(WindowOptions {
            window_bounds: Some(if maximized {
                WindowBounds::Maximized(window_bounds)
            } else {
                WindowBounds::Windowed(window_bounds)
            }),
            // macOS / Windows: custom-drawn title bar (transparent OS chrome).
            // Linux: server-side decorations show the title from
            // `with_app_identity` ("Zedis") — see issue #106.
            #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
            titlebar: Some(TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: Some(gpui::point(px(9.0), px(9.0))),
            }),
            // macOS only: create the window hidden and reveal it after
            // the first themed frame (see on_next_frame below) so
            // there's no white flash before the theme paints. Windows
            // must be shown immediately — its frames are driven by
            // WM_PAINT, which hidden windows never receive, so the
            // "reveal on first frame" deadlocks and the window never
            // appears (the 0.4.5/0.4.6 auto-hide bug). Its backing is
            // a black brush, so there's no white flash to hide anyway.
            // Linux too — Wayland can't reliably reveal a window that
            // was never mapped.
            show: cfg!(not(target_os = "macos")),
            window_min_size: Some(main_window_min_size()),
            // The custom title bar zooms on a double-click (`TitleBar` →
            // `titlebar_double_click`) and drags via `start_window_move`.
            // AppKit has to be told the app owns that region, which is
            // what `TitleBar::window_options` sets. Left to AppKit, the
            // same double-click sends a second `zoom:`, and `zoom:`
            // toggles, so the window grows and then returns to the frame
            // it had. Only this window: a secondary window still drags
            // with the system title bar (`own_title_strip`), and the flag
            // would take that drag away.
            app_owns_titlebar_drag: true,
            ..Default::default()
        }),
        |window, cx| {
            #[cfg(target_os = "macos")]
            window.on_window_should_close(cx, move |_window, cx| {
                cx.hide();
                false
            });
            // Reveal the (hidden) window only after the first frame has
            // painted, so the user never sees the default white backing
            // before the themed background. Pairs with `show: false`.
            // macOS only: it paints hidden windows; Windows/Linux never
            // deliver a frame to an unmapped window, so this callback
            // would never fire there (see the `show:` comment above).
            #[cfg(target_os = "macos")]
            window.on_next_frame(|window, _cx| window.activate_window());
            // CI smoke mode: a painted first frame is exactly the
            // signal the 0.4.5/0.4.6 Windows regression killed
            // (hidden windows never get WM_PAINT, so no frame ever
            // comes). Success → exit 0; the watchdog in `main`
            // turns "no frame" into exit 2.
            if is_smoke_test() {
                // Stage 1: the window exists. Printed on every platform
                // (useful in the log either way); with the `window` gate
                // it is also the success signal, after a grace period
                // long enough for a startup panic to surface.
                println!("ZEDIS_SMOKE_WINDOW");
                if smoke_gate_is_window() {
                    std::thread::spawn(|| {
                        std::thread::sleep(std::time::Duration::from_secs(5));
                        println!("ZEDIS_SMOKE_OK (window gate)");
                        std::process::exit(0);
                    });
                }
                // Stage 2: two consecutive painted frames — the first proves the
                // window mapped and drew (`show_initially` on Windows), and
                // scheduling a second via `refresh` + `on_next_frame` proves
                // post-first-frame VSync / FrameRequest wakeups still work
                // (catches the gpui-fast-windows 0.1.23 lost-wakeup deadlock,
                // which painted frame 1 and permanently stalled frame 2+).
                window.on_next_frame(|window, _cx| {
                    window.refresh();
                    window.on_next_frame(|_window, _cx| {
                        println!("ZEDIS_SMOKE_OK");
                        std::process::exit(0);
                    });
                });
                // Note for CI: under Xvfb + llvmpipe this hook has
                // never fired — the frame-present signal doesn't
                // arrive in that environment even with redraws
                // forced every second (verified 2026-07-17), so the
                // Linux smoke step runs best-effort until that's
                // understood upstream. Real displays (macOS /
                // Windows runners, actual Linux desktops) fire it
                // normally.
            }
            let zedis_view = cx.new(|cx| Zedis::new(window, cx));
            // Activate the target connection + view now that the views
            // are subscribed. Deep-link launch args (`--server
            // <id|name>`, `--db <n>`, `--route <view>`) override the
            // remembered state piecewise; with no args this restores
            // the last session. The re-select makes the emitted
            // ServerSelected load the connection (content) and
            // highlight its sidebar row.
            {
                let store = cx.global::<ZedisGlobalStore>().clone();
                store.update(cx, |state, cx| {
                    let cli_server = cli_server_override();
                    let cli_db = cli_db_override();
                    if cli_server.is_none() && cli_route_override().is_none() && state.has_pending_server_restore() {
                        state.activate_deferred_boot(cx);
                        return;
                    }
                    // Target connection: the CLI server wins; else the
                    // remembered one, validated (it may have been
                    // deleted since the last run).
                    let target: Option<(String, usize)> = match &cli_server {
                        Some(id) => Some((id.clone(), cli_db.unwrap_or_else(|| state.open_db_for(id)))),
                        None => state
                            .selected_server()
                            .cloned()
                            .filter(|(id, _)| get_server(id).is_ok())
                            // A pinned DB wins over the remembered one
                            // here too, so a restart lands where a
                            // sidebar click would; `--db` still wins
                            // over both.
                            .map(|(id, db)| {
                                let db = cli_db.unwrap_or_else(|| state.open_db_from(&id, db));
                                (id, db)
                            }),
                    };
                    // Target view: explicit --route wins; a bare
                    // --server implies the editor (a deep link should
                    // land on that server, not whatever page was
                    // persisted); otherwise the restored route's view.
                    let (view, cli_metrics_tab) = match (cli_route_override(), cli_server.is_some()) {
                        (Some(CliRoute::App(route)), _) => {
                            state.activate(route, cx);
                            return;
                        }
                        (Some(CliRoute::View(view, tab)), _) => (Some(view), tab),
                        (None, true) => (Some(ServerView::Editor), None),
                        (None, false) => (state.route().server_view(), None),
                    };
                    if let Some(tab) = cli_metrics_tab {
                        state.set_pending_metrics_tab(Some(tab));
                    }
                    let route = match (view, target) {
                        (Some(view), Some((id, db))) => Route::Server {
                            id: id.into(),
                            db,
                            view,
                        },
                        (Some(_), None) => {
                            warn!("server view requested but no valid server available; opening Home");
                            Route::Home
                        }
                        // Restored app-level route (or Home).
                        (None, _) => state.route(),
                    };
                    state.activate(route, cx);
                });
            }
            // A redis:// link on the command line lands on that server,
            // over the restored / deep-linked route above.
            open_redis_urls(cli_redis_urls(), cx);
            // Global (focus-independent) ⌘K handler — element
            // `.on_action` is focus-routed and dies when the
            // palette closes and orphans its focus handle.
            let weak_zedis = zedis_view.downgrade();
            cx.on_action(move |_: &PaletteAction, cx: &mut App| {
                if let Some(view) = weak_zedis.upgrade() {
                    view.update(cx, |zedis, cx| zedis.toggle_command_palette(cx));
                }
            });
            // Global (focus-independent) ⌘P — recent keys Quick Open.
            let weak_zedis_recent = zedis_view.downgrade();
            cx.on_action(move |_: &RecentKeysAction, cx: &mut App| {
                if let Some(view) = weak_zedis_recent.upgrade() {
                    view.update(cx, |zedis, cx| zedis.toggle_recent_keys_palette(cx));
                }
            });
            // Global (focus-independent) ⌘⇧F — multi-database search.
            let weak_zedis_multi_search = zedis_view.downgrade();
            cx.on_action(move |_: &MultiSearchAction, cx: &mut App| {
                if let Some(view) = weak_zedis_multi_search.upgrade() {
                    view.update(cx, |zedis, cx| zedis.toggle_multi_search(cx));
                }
            });
            // Global (focus-independent) ⌘/ handler — same
            // rationale as the ⌘K handler above; also the target
            // of the command palette's "Keyboard Shortcuts" row.
            let weak_zedis_shortcuts = zedis_view.downgrade();
            cx.on_action(move |_: &ShortcutsAction, cx: &mut App| {
                if let Some(view) = weak_zedis_shortcuts.upgrade() {
                    view.update(cx, |zedis, cx| zedis.toggle_shortcuts(cx));
                }
            });
            #[cfg(not(target_family = "wasm"))]
            {
                // Manual "Check for Updates" (app menu) — focus-independent
                // like the handlers above so it works regardless of focus.
                let weak_zedis_update = zedis_view.downgrade();
                cx.on_action(move |e: &UpdateAction, cx: &mut App| {
                    let Some(view) = weak_zedis_update.upgrade() else {
                        return;
                    };
                    match e {
                        UpdateAction::Check => {
                            view.update(cx, |zedis, cx| zedis.check_for_updates(true, false, cx));
                        }
                        UpdateAction::OpenPrompt => view.update(cx, |zedis, cx| zedis.open_update_prompt(cx)),
                        UpdateAction::Install => view.update(cx, |zedis, cx| zedis.install_available_update(cx)),
                        UpdateAction::Skip => view.update(cx, |zedis, cx| zedis.skip_available_update(cx)),
                    }
                });
                // Silent startup check: at most one per `UPDATE_CHECK_INTERVAL`,
                // skippable per-version, only if enabled. The update chip lives
                // in the always-visible title bar, so this can run on any route.
                let auto_due = {
                    let store = cx.global::<ZedisGlobalStore>().read(cx);
                    store.auto_update_check() && store.update_check_due()
                };
                if auto_due {
                    zedis_view.update(cx, |zedis, cx| zedis.check_for_updates(false, false, cx));
                }
            }
            // Config files damaged at startup (`zedis.toml` /
            // `redis-servers.toml`) were quarantined before the window
            // existed; surface the outcome now that there is one.
            zedis_view.update(cx, |zedis, _| {
                zedis.pending_config_recoveries = take_config_recoveries();
                #[cfg(not(target_family = "wasm"))]
                {
                    zedis.desktop.pending_crash = take_pending_crash();
                }
            });
            // Desktop "What's new" after an update: always silently record the
            // current version, and queue a non-modal toast only when a prior
            // launch recorded an older version and servers are configured.
            #[cfg(not(target_family = "wasm"))]
            {
                let last_seen = cx
                    .global::<ZedisGlobalStore>()
                    .read(cx)
                    .last_seen_version()
                    .map(str::to_string);
                let has_servers = get_servers().is_ok_and(|servers| !servers.is_empty());
                if let Some(version) = evaluate_whats_new_on_launch(last_seen.as_deref(), VERSION, has_servers) {
                    zedis_view.update(cx, |zedis, _| zedis.desktop.pending_whats_new = Some(version));
                }
                if last_seen.as_deref() != Some(VERSION) {
                    update_app_state_and_save_quiet(cx, "record_last_seen_version", |state, _| {
                        state.set_last_seen_version(VERSION.to_string())
                    });
                }
            }
            cx.new(|cx| apply_font_fallbacks(Root::new(zedis_view, window, cx)))
        },
    )
    .detach_and_log_err(cx);
}

/// Show the logs folder in the system's file manager.
#[cfg(not(target_family = "wasm"))]
fn open_logs_folder(cx: &mut App) {
    match logs_dir() {
        // `logs_dir` creates the directory, so it exists even before any
        // log line has been written.
        Some(logs) => cx.open_with_system(&logs),
        None => error!("failed to resolve logs directory"),
    }
}

#[cfg(target_family = "wasm")]
fn open_logs_folder(_cx: &mut App) {
    warn!("there is no logs folder in the browser build");
}

/// The native menu bar. Every item is an action that already has a handler
/// and, where it has one, a shortcut from `HOT_KEYS` — the menu is where a
/// Mac user looks for both, and it used to hold three menus without
/// Settings…, File, View or Help.
#[cfg(not(target_family = "wasm"))]
fn app_menus() -> Vec<Menu> {
    let mut app_items = vec![
        MenuItem::action("About Zedis", MemuAction::About),
        MenuItem::separator(),
        MenuItem::action("Settings…", SettingsAction::Editor),
        MenuItem::separator(),
    ];
    // App Store builds update via the App Store — hide the manual check.
    if !is_app_store_build() {
        app_items.push(MenuItem::action("Check for Updates…", UpdateAction::Check));
        app_items.push(MenuItem::separator());
    }
    app_items.extend([
        MenuItem::action("Hide Zedis", MemuAction::Hide),
        MenuItem::action("Hide Others", MemuAction::HideOthers),
        MenuItem::action("Show All", MemuAction::ShowAll),
        MenuItem::separator(),
        MenuItem::action("Quit Zedis", MemuAction::Quit),
    ]);
    let menu = |name: &'static str, items: Vec<MenuItem>| Menu {
        name: name.into(),
        items,
        disabled: false,
    };
    vec![
        menu("Zedis", app_items),
        menu(
            "File",
            vec![
                MenuItem::action("New Tab", WorkspaceTabAction::New),
                MenuItem::action("New Connection…", MemuAction::NewConnection),
                MenuItem::action("New Key", EditorAction::Create),
                MenuItem::separator(),
                MenuItem::action("Close Window", MemuAction::Close),
            ],
        ),
        // The standard Edit menu: macOS routes these to the focused text
        // field through the OS actions, and the inputs' own bindings answer
        // the shortcuts the menu shows.
        menu(
            "Edit",
            vec![
                MenuItem::os_action("Undo", Undo, OsAction::Undo),
                MenuItem::os_action("Redo", Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", Cut, OsAction::Cut),
                MenuItem::os_action("Copy", Copy, OsAction::Copy),
                MenuItem::os_action("Paste", Paste, OsAction::Paste),
                MenuItem::separator(),
                MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            ],
        ),
        menu(
            "View",
            vec![
                MenuItem::action("Command Palette", PaletteAction::Toggle),
                MenuItem::action("Recent Keys", RecentKeysAction::Toggle),
                MenuItem::action("Toggle Sidebar", ToggleSidebar),
                MenuItem::action("Toggle Terminal", EditorAction::Cmd),
                MenuItem::separator(),
                MenuItem::action("Zoom In", ZoomAction::In),
                MenuItem::action("Zoom Out", ZoomAction::Out),
                MenuItem::action("Actual Size", ZoomAction::Reset),
            ],
        ),
        menu(
            "Window",
            vec![
                MenuItem::action("Minimize", WindowAction::Minimize),
                MenuItem::action("Zoom", WindowAction::Zoom),
                MenuItem::action("Toggle Full Screen", WindowAction::ToggleFullscreen),
            ],
        ),
        menu(
            "Help",
            vec![
                MenuItem::action("Keyboard Shortcuts", ShortcutsAction::Toggle),
                MenuItem::action("Open Logs Folder", MemuAction::OpenLogs),
                MenuItem::action("Export Diagnostics…", DiagnosticsAction::Export),
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use crate::connection::install_crypto_provider;

    /// Both rustls backends are in this binary's build — ring through the
    /// Redis stack, aws-lc-rs through gpui-kit's HTTP client — and rustls
    /// panics on `ClientConfig::builder()` until one is picked. This crate
    /// is where they meet, so this is where it is checked.
    #[test]
    fn rustls_has_a_process_level_crypto_provider() {
        install_crypto_provider();
        // Panics ("Could not automatically determine the process-level
        // CryptoProvider") without the install above.
        #[expect(
            deprecated,
            reason = "redis still calls ClientConfig::builder(), which panics without a process-level CryptoProvider when both ring and aws-lc-rs are linked"
        )]
        let _ = rustls::ClientConfig::builder();
    }
}
