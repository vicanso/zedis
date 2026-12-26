# UI Refinement Plan

Written 2026-12-16 at `main` @ `5a9336db` (`gpui-kit 1.0.0`, after v0.19.0). Sources: a debug build launched with an isolated `ZEDIS_CONFIG_DIR` against local Redis (read-only, ~100k demo keys), opened via `zedis://open?server=127.0.0.1&db=0&key=cart:items:slate-zinc-2961`; the open-debt baseline in `docs/agents/ui-design-standards.md` §11; and production line counts across the workspace.

Each item is scoped to be implemented, verified, and reviewed independently. Items are ordered by impact on everyday usability.

## Why this plan exists

Zedis already covers more functionality than Another Redis Desktop Manager (ARDM), Tiny RDM, and Redis Insight, and `docs/agents/product-polish-plan.md` resolved the first-five-minutes onboarding and decoder blockers. What remains is visual noise and density on the surfaces users stare at all day: the key tree, collection tables, and surrounding shell chrome.

This plan subtracts visual clutter, tightens alignment, and sharpens keyboard/i18n coverage without adding new feature panels. **Until P0 items are done, do not add new panels.**

## Evidence: everyday surfaces today

![Empty editor: misaligned two-column shortcut card, repeated DB indicators, duplicated title address, and folder counts](./screenshots/refine-empty-editor.png)

![Hash editor: repeated key-type labels and zebra stripes in the tree, repeated row format chips, always-on checkbox/empty TTL columns, and mismatched sidebar active fills](./screenshots/refine-hash-editor.png)

Captured from the current debug build (`5a9336db`). Things to notice:
- **Empty editor (`refine-empty-editor.png`):**
  - The shortcut guide card's left column wraps `"Multi-database search"` onto two lines, shifting its rows out of alignment with the right column.
  - The database index appears three times simultaneously: `db 0` in the title bar, `db0 ▾` in the key-tree header, and `DB: 0 ▾` in the status bar.
  - The title bar repeats the host when the server is named after its address (`127.0.0.1` followed by `127.0.0.1:6379 · db 0`).
  - Partial-scan folder counts render bare `40+` labels with no hover explanation.
- **Hash editor (`refine-hash-editor.png`):**
  - Every leaf row under `cart : items` renders an orange `HASH` label on top of alternating zebra stripes, creating heavy visual noise in homogeneous folders.
  - The `DataTable` repeats a `messagepack` chip on every row, keeps a wide empty `TTL` column when no loaded field expires, and always reserves the leading checkbox column.
  - The status bar applies monospace across unit words (`clients`, `slow`, `nodes`) and text labels, not just numbers.
  - The sidebar paints the active connection with `sidebar_accent` and the active tool (`Keys`) with a different `list_active` fill.

## Open decisions (maintainer)

| Step | Question | Recommendation | Status |
|---|---|---|---|
| **R0.3** | Keep all three DB indicators (`title_bar`, `key_tree`, `status_bar`)? | Keep `key_tree` as the interactive switcher and `db N` in `title_bar` for context; make `status_bar` DB read-only or drop it after v0.20 ships with no DB-switch reports | Needs decision |
| **R0.5** | Keep alternating zebra stripes in the key tree? | Remove zebra stripes, relying on `list_hover` and `list_active`; if kept, move stripe colors into `src/helpers/color.rs` | Needs decision |
| **R0.6** | Default value for the new row-density preference? | Keep **Comfortable** (current pitch) as default and offer **Compact** in Settings | Needs decision |
| **R0.8b** | Auto-hide the Hash `TTL` column when no loaded field has a TTL? | Hide the `TTL` column until at least one loaded field expires (the row context menu still sets field TTL) | Needs decision |
| **R0.8c** | Hide collection-table checkboxes until multi-select mode starts? | Add a footer multi-select toggle in `kv_table/toolbar.rs` and show the checkbox column only when active or rows are ticked | Needs decision |

## Rules every step follows

- **Desktop first (ADR 9):** Browser changes must not alter desktop behavior. Gate at `module > item > statement`, run `make lint` and `make check-web`.
- **Nothing in `src/` speaks Redis (ADR 10):** Keep Redis commands in `crates/zedis-connection` with live tests (`crates/zedis-connection/tests/live/`), `command_floors.rs`, and `read_only_commands.rs`.
- **UI standards:** Load `.claude/skills/gpui-kit/SKILL.md`, `.claude/skills/gpui-kit-design-guides/SKILL.md`, and `docs/agents/ui-design-standards.md` before any UI work. Check light and dark themes, minimum `960×600` width, and enlarged UI font sizes.
- **File size:** Never grow files near the 1,500-line production ceiling (`search_manager/render.rs`, `function_editor.rs`, `editor/render.rs`, `key_tree.rs`, `servers.rs`); place new cohesive UI blocks in `<module>/*.rs` submodules.
- **Timers & dates:** Define timer intervals in `src/helpers/pacing.rs` and format user-facing times through `src/helpers/datetime.rs`.
- **Locales:** Update all 8 `locales/*.toml` files (`make check-locales`).
- **Tests & IDs:** Add a `#[gpui::test]` using `test_support::init_ui` for every UI change and preserve existing shared test control IDs.
- **Gates:** Run `make fmt`, `make lint`, `make test`, plus `make check-web` / `make lint-fast` when applicable. Never commit; propose a single-line conventional commit message.

---

## P0 — Everyday surfaces

### R0.1 Fix shortcut guide card row alignment
- **Files:** `src/views/editor/render.rs` (`ACT_HINTS` at L33, `render_no_key_selected` at L852, `hint_column` at L867, `guide` card at L956); put the rewritten guide card into a new `src/views/editor/guide.rs` submodule (`editor/render.rs` is already at 1,298 production lines).
- **Problem:** Two independent `v_flex()` columns (`hint_column(cx, &FIND_HINTS)` and `hint_column(cx, &ACT_HINTS)`) wrap independently, so wrapping `"Multi-database search"` in the left column misaligns every subsequent row between columns.
- **Fix:** Pair hints by row (`h_flex().w_full().items_start().gap_x_6()` containing two equal `.flex_1().min_w_0()` cells) so any wrapped label grows the shared row track; fall back to a single stacked column below a narrow breakpoint.
- **Verify:** `#[gpui::test]` asserting aligned row bounds, plus screenshots at `960×600` and in `de` locale.

### R0.2 Deduplicate address in title bar when connection name matches host
- **Files:** `src/views/title_bar.rs` (`selected_server_info` at L105–133, `render` at L448–515).
- **Problem:** Quick-connect and default names use `host:port` (or `host`), producing redundant titles like `127.0.0.1 · 127.0.0.1:6379 · db 0`.
- **Fix:** Add a pure helper `title_parts(name, host, port, db)` that omits the `host:port` segment when `name` trimmed (case-insensitive) equals `host` or `host:port`. Keep the trailing `PROD` tag position and hover tooltip unchanged.
- **Verify:** Unit tests covering matching `host`, matching `host:port`, custom names, and trailing `PROD` labels.

### R0.3 Rationalize triple DB display *(Needs decision)*
- **Files:** `src/views/title_bar.rs`, `src/views/key_tree/db_select.rs`, `src/views/status_bar/server_status.rs` (L233–268).
- **Problem:** `db 0`, `db0 ▾`, and `DB: 0 ▾` all appear at once, with two interactive switchers competing for attention.
- **Context & Recommendation:** The status-bar switcher was kept deliberately in `product-polish-plan.md` P0.1 after six "can't switch DB" reports (`#13`, `#65`, `#88`, `#89`, `#126`, `#310`). Keep the key-tree `db_select` as the primary switcher and `db N` in the title bar so window headers/screenshots remain self-identifying; turn the status-bar `DB` control into read-only text or remove it once v0.20 ships with no new DB-switching issues.
- **Verify:** `#[gpui::test]` verifying remaining DB selector(s) and command palette sync.

### R0.4 Quiet key-tree type labels
- **Files:** `src/views/key_tree/delegate.rs` (L521 `KeyTypeBadge::new(entry.key_type).plain(true)`), `src/views/key_tree.rs` (`TYPE_BADGE_COL_REMS`), `src/components/key_type_badge.rs`.
- **Problem:** Bright colored type codes (`HASH`, `STR`, `SET`) on every leaf row dominate folders where every key shares one type.
- **Fix:** Style the tree's `plain(true)` variant in neutral muted foreground (`docs/agents/ui-design-standards.md`: "neutral badges") while keeping the existing fixed `TYPE_BADGE_COL_REMS` lane so key names stay aligned; keep colored pills in the editor header. Optionally suppress or dim repeated type codes when every visible sibling leaf in an expanded folder has the same type.
- **Verify:** Light/dark screenshots and `#[gpui::test]` checking label contrast and lane width.

### R0.5 Remove or centralize key-tree zebra stripes *(Needs decision)*
- **Files:** `src/views/key_tree/delegate.rs` (L208–235 `stripe_bg` using `Hsla::white()`/`Hsla::black()`, L325), `src/views/key_tree/build.rs` (L654, L704 `entry.stripe`).
- **Problem:** Alternating stripes add background noise across dense trees and introduce raw `Hsla` alpha literals inside a view module.
- **Recommendation:** Remove `entry.stripe` and zebra fills, relying on `list_hover` and `list_active` (consistent with `docs/agents/ui-design-standards.md` §11). If stripes are kept, move the tint calculation into `src/helpers/color.rs` with contrast tests.
- **Verify:** `#[gpui::test]` and visual check in light/dark themes.

### R0.6 Add row-density preference (Compact / Comfortable) *(Needs decision on default)*
- **Files:** Key-tree and `kv_table` row height/padding constants (`src/views/key_tree/delegate.rs`, `src/components/kv_delegate.rs`), app config (`src/states/app.rs` with `#[serde(default)]`), `src/views/setting_editor/fields.rs`, all 8 `locales/*.toml`.
- **Problem:** Tree rows use a generous pitch (~26pt) that fits only ~22 keys in a standard laptop viewport.
- **Fix:** Add a `RowDensity` enum (`Comfortable` / `Compact`) in app settings. `Compact` drops one text step and tightens vertical row padding (`py_1` / `mb_0`) across `ZedisKeyTree` and `ZedisKvTable`. **Pitfall:** keep `uniform_list` / `List` item heights locked to the rendered row height so scrolling and `sticky_ancestors` stay exact.
- **Recommendation:** Keep `Comfortable` as the default so existing layouts do not shift unexpectedly.
- **Verify:** `#[gpui::test]` toggling density, config serialization round-trip test, and `960×600` screenshot.

### R0.7 Clarify partial-scan folder counts (`40+`)
- **Files:** `src/views/key_tree/delegate.rs` (L392–399 `entry.is_incomplete_folder`), `src/views/key_tree/build.rs` (`stamp_incomplete_folders` at L794–812), `src/views/status_bar/server_status.rs` (L386–413), all 8 `locales/*.toml`.
- **Current state:** `status_bar/server_status.rs` already places `zedis-status-bar-scan-more` (`ChevronsDown`, triggering `state.scan_next(cx)`) next to `zedis-status-bar-key-count` (with `key_count_tooltip`), and `stamp_incomplete_folders` already strips `+` once a folder or root scan completes. Only the folder `N+` text in the tree has no explanation.
- **Fix:** Attach a localized tooltip to incomplete folder counts (`"At least %{count} loaded — folder scan incomplete"`) and optionally refine `status_bar.key_count_tooltip` to explicitly mention scanned vs total keys.
- **Verify:** `#[gpui::test]` asserting the tooltip on incomplete folder counts and absence of `+` after completion, plus `make check-locales`.

### R0.8 Declutter collection tables (`ZedisKvTable` / `ZedisKvDelegate`)
- **Files:** `src/views/kv_table.rs` (L376 `selectable`), `src/views/kv_table/layout.rs`, `src/views/kv_table/toolbar.rs`, `src/components/kv_delegate.rs` (L528–604), `src/views/hash_editor.rs` (L395–405), all 8 `locales/*.toml`.
- **Changes:**
  - **(a) Column-level uniform format indicator:** Inspect loaded rows (or the visible slice) in `ZedisKvDelegate`; when every non-plain element shares one format (e.g. `messagepack`), display it once in the `Value` header (`Value · messagepack`) and omit redundant per-row `Tag` chips. Keep per-row chips when formats are mixed.
  - **(b) Auto-hide empty Hash TTL column *(Needs decision)*:** Only append the `TTL` column in `ZedisHashEditor` / dynamic `columns()` refresh when at least one loaded field has an active TTL (`!hash.field_ttls.is_empty()` or `expiring_only` is active). Row right-click menus (`KvRowMenu::ttl`) still allow setting a field's first TTL.
  - **(c) On-demand checkbox column *(Needs decision)*:** Currently `kv_table.rs:376` turns `selectable` on permanently whenever `KvTableMode::REMOVE` is active, and `kv_table/toolbar.rs` has no toggle button — checkboxes are the only entry point for row selection. Add a compact multi-select toggle in `toolbar.rs` and render `KvTableColumnType::Select` only while multi-select mode is enabled or `selected_count > 0` (matching `key_tree/delegate.rs:224`).
- **Verify:** `#[gpui::test]` for uniform vs mixed format headers, dynamic Hash TTL column appearance on `HEXPIRE`, and multi-select toggle behavior.

### R0.9 Limit status bar monospace to numeric readouts
- **Files:** `src/views/status_bar.rs` (L671), `src/views/status_bar/telemetry.rs` (L27 `LATENCY_LABEL_CHARS`, L347–382 `metric_chip`), `src/views/status_bar/server_status.rs` (L177, L414–427).
- **Current state:** Dividers are already 1px hairlines (`ZedisDivider::new().compact()` in `crates/zedis-ui/src/divider.rs:60`), unit words (`clients`, `slow`, `nodes`) already use `.text_xs().text_color(muted_foreground)`, and all chips already have tooltips (`locales/en.toml`: `metric_latency_hint`, `clients_connected_blocked`, `slowlog_stat_tooltip`, `key_count_tooltip`). However, `status_bar.rs:671` sets `.font_family(get_mono_font_family())` on the entire bar root, forcing prose labels (`Connected`, `clients`, `slow`, `nodes`) into monospace.
- **Fix:** Remove `.font_family(get_mono_font_family())` from the status bar root so status text and unit labels use the UI font, and apply mono explicitly to numeric value labels (latency, memory, clients, slow, key count, nodes, DB index). Keep `LATENCY_LABEL_CHARS` fixed-width mono padding intact so heartbeat ticks do not shift neighboring chips.
- **Verify:** `#[gpui::test]` on status bar render and visual inspection at `960×600` and enlarged font.

### R0.11 Unify sidebar active-row treatment
- **Files:** `src/views/sidebar.rs` (L918 `selected_bg`, L925 `list_active_bg`), `src/views/sidebar/tools.rs` (L197).
- **Problem:** The selected connection row uses `theme.sidebar_accent` while the active tool row underneath (`Keys`) uses `theme.list_active`, producing two competing selection pills in one list.
- **Fix:** Keep `list_active` solely on the active destination row (or active connection when no sub-panel strip is shown), and represent the active connection through its live status dot and label weight/color rather than a second competing surface fill.
- **Verify:** Light/dark sidebar screenshots and `#[gpui::test]` checking active/selected states.

---

## P1 — Keyboard, discoverability, and i18n robustness

### R1.1 Expand `key_context` scopes for core workflows
- **Files:** Register contexts and bindings in `src/helpers/action.rs` (`KeyBinding::new`) and wire `.key_context(...)` in `src/views/key_tree.rs`, `src/views/kv_table.rs`, and `src/views/bytes_editor.rs` / `editor.rs`. *(Note: `src/views/hotkeys.rs` is the Redis `HOTKEYS` inspection panel, not app keyboard shortcuts.)*
- **Problem:** Only 4 `key_context(...)` scopes exist across all views (`bytes_editor/bars.rs`, `value_diff.rs`, `config_editor/render.rs`, `content.rs`).
- **Fix:** Add dedicated scopes for `KeyTree`, `KvTable`, and `ValueEditor` supporting arrow navigation, `Enter` open/edit, `Space` selection toggle, `Delete`/`Backspace` confirm delete, and `Escape` returning focus cleanly without losing scroll state.
- **Verify:** GPUI keystroke dispatch `#[gpui::test]`s for each scope.

### R1.2 Pin and reorder sidebar tool shortcuts
- **Files:** `src/views/sidebar/tools.rs` (`tool_specs` at L59–98), app state (`src/states/app.rs` with `#[serde(default)]` defaulting to the current 6 entries), `src/views/status_bar/tools_menu.rs`, all 8 `locales/*.toml`.
- **Problem:** The 6 sidebar destinations under the active connection (`Keys`, `Terminal`, `Metrics`, `Slowlog`, `MemoryAnalysis`, `Clients`) are hard-coded while 40+ tools sit behind `All tools…`.
- **Fix:** Persist `sidebar_panels: Vec<ServerView>` (seeded with today's defaults), expose `Pin to sidebar` / `Unpin` actions on `All tools…` entries and `Move up` / `Move down` context-menu actions on pinned sidebar rows (no drag-and-drop complexity). Respect capability/command gating via the existing `server_view_gate` source of truth.
- **Verify:** `#[gpui::test]` for pin/unpin/reorder + config persistence test.

### R1.3 Dev-only pseudo-locale (`ZEDIS_PSEUDO_LOCALE=1`)
- **Files:** `src/i18n_loader.rs` (`LazyLocaleBackend::translate` / `lookup`).
- **Problem:** 3,106 keys across 8 languages make text wrapping and clipping bugs (like R0.1) easy to miss in English-only checks. Adding a 9th `.toml` file would trip the 8-locale parity check in `build.rs` and `tests/locale_keys.rs`.
- **Fix:** Under `#[cfg(debug_assertions)]`, when `ZEDIS_PSEUDO_LOCALE=1` is set, transform resolved English strings at runtime by wrapping in `⟦…⟧` and expanding length ~40% (preserving `%{var}` interpolation placeholders). Use it to sweep screenshots at `960×600`.
- **Verify:** Unit test confirming placeholder preservation and debug-only gating; `make check-locales` remains untouched.

### R1.4 Audit multiple `.primary()` CTAs
- **Files:** The 33 `.primary()` sites cataloged in `docs/agents/ui-design-standards.md` §11 (`key_export.rs`, `compare_window.rs`, `keyspace_notifications.rs`, `search_manager/{render,cursor}.rs`, `migration_window/sections.rs`, `function_editor.rs`, `lua_script_library/render.rs`, etc.).
- **Fix:** Audit each conditional/tabbed view so at most one `.primary()` button is visible at once in any active mode; demote secondary actions to `.outline()` or `.ghost()`.
- **Verify:** Per-view `#[gpui::test]` asserting `<= 1` visible primary button per mode.

---

## P2 — Engineering, distribution, and backlog

### R2.1 Split files above or near the 1,500-line production ceiling
- **Measured production line counts** (lines before `#[cfg(test)]`):
  - **Over 1,500 prod lines:** `src/views/search_manager/render.rs` (1,515).
  - **1,200–1,499 prod lines:** `src/views/function_editor.rs` (1,477), `src/views/acl_manager.rs` (1,384), `src/views/memory_analysis/render.rs` (1,382), `crates/zedis-connection/src/bridge.rs` (1,378), `src/views/key_export.rs` (1,371), `src/views/monitor.rs` (1,349), `src/views/editor/render.rs` (1,298), `src/states/app.rs` (1,294), `src/views/metrics.rs` (1,279), `src/views/key_tree.rs` (1,278), `src/views/value_search.rs` (1,240).
  - **Note:** `src/states/server.rs` (359 prod / 2,075 total) and `src/views/bytes_editor.rs` (48 prod / 1,749 total) are mostly inline tests and do not need production splits.
- **Fix:** Follow `docs/agents/refactor-plan.md` using pure structural moves into `<module>/*.rs` submodules (no `mod.rs`). Priority order: `search_manager/render.rs` → `function_editor.rs` → `acl_manager.rs` → `memory_analysis/render.rs` → `key_export.rs` → `states/app.rs`. Re-measure production lines before starting with:
  `python3 -c 'import glob; ...'` counting lines before the first `#[cfg(test)]`.
- **Verify:** `make lint`, `make test`, `make check-web` after each split.

### R2.2 Refresh `docs/agents/screenshots/` with a reproducible local script
- **Files:** `docs/agents/screenshots/*.png` (currently stale from 2026-11-16), new manual helper `scripts/ui-screenshots.sh`.
- **Fix:** Script a repeatable local macOS capture pass: launch the debug binary with an isolated `ZEDIS_CONFIG_DIR`, drive routes/keys via `zedis://` deep links, query window bounds via `osascript`, and capture with `screencapture` (local maintainer tool only, not CI). Refresh the baseline screenshots (`editor_dark`, `editor_light`, `min_width_960`, `enlarged_font_rem_20`, etc.).
- **Verify:** Run the script locally and visually inspect light/dark/`960×600` captures.

### R2.3 Cloud connection JSON import (ElastiCache / Memorystore / Azure Cache)
- **Files:** `src/views/servers.rs` (`resolve_import_input`, `IMPORT_FILE_EXTENSIONS`, `ImportError`), `src/views/servers/transfer.rs`, `crates/zedis-connection` / `zedis-core` import parser, all 8 `locales/*.toml`.
- **Current state:** Managed cloud names (`ElastiCache`, `Azure Cache`, `Memorystore`) currently appear only in docs and comments (`crates/zedis-core/src/features.rs`, `crates/zedis-connection/src/config.rs`, `manager/pool.rs`), with no cloud CLI JSON importer yet.
- **Fix:** Extend the existing paste/drop import pipeline to parse JSON output from `aws elasticache describe-cache-clusters`, `gcloud redis instances list --format=json`, and `az redis list` without adding cloud SDK dependencies; map endpoints, TLS flags, and cluster mode into saved `RedisServer` entries.
- **Verify:** Unit tests in `zedis-core` / `zedis-connection` with sanitized CLI JSON fixtures, plus `make check-web`.

### R2.4 Local-only panel usage counter
- **Files:** New store in `crates/zedis-db/src/` (registered in `crates/zedis-db/src/lib.rs` `ensure_schema`, `#[serde(default)]`, skip unreadable rows), wired on `ServerView` transitions and surfaced in `src/views/troubleshoot_report.rs` summary.
- **Fix:** Count local opens and last-used timestamps per `ServerView` in `redb` (never transmitted off-device; respects Zedis no-telemetry guarantee). Feeds future `kit-adoption-and-trim-plan.md` trims and smart defaults for R1.2.
- **Verify:** `zedis-db` schema migration/round-trip unit tests.

### R2.5 Maintainer backlog & issue cleanup
- Close `#155` (Flatpak instructions landed in README via `product-polish-plan.md` P3.3) and triage `#9`.
- Deferred A3 items from `differentiation-plan.md` (alert webhook delivery + system tray alert indicator & quick jump) landed (`crates/zedis-core/src/alerts.rs`, `crates/zedis-db/src/alerts.rs`, `src/helpers/alert_webhook.rs`, `src/views/metrics/alerts_dialog.rs`, `src/states/server/alerts.rs`, `src/tray.rs`).
- Track `#15` (Windows SignPath signing; awaits production certificate issuance before setting `SIGNPATH_RELEASE_SIGNING`).

---

## Checked, no action

- **Key-tree sticky ancestor overlay clipping (`src/views/key_tree/render.rs:230, 290–311`):** `#ktree-sticky-path` already sets an opaque `cx.theme().sidebar` background and a 1px bottom hairline (`border_b_1()`). The half-row visible immediately beneath `cart : items` in `refine-hash-editor.png` is standard pixel-offset scrolling underneath the sticky header, not missing backdrop chrome.

---

## Progress tracker

| Step | Area | Summary | Status |
|---|---|---|---|
| R0.1 | Empty editor | Row-paired shortcut guide grid in `editor/guide.rs` | Done |
| R0.2 | Title bar | Omit `host:port` when connection name matches host | Done |
| R0.3 | Chrome | Rationalize triple DB display (`title_bar` / `key_tree` / `status_bar`) | Done |
| R0.4 | Key tree | Neutral muted key-type labels in tree rows | Done |
| R0.5 | Key tree | Remove (or centralize) alternating zebra stripes | Done |
| R0.6 | Density | Compact / Comfortable row-density setting | Done |
| R0.7 | Key tree | Tooltip explaining incomplete folder `N+` counts | Done |
| R0.8a | Tables | Hoist uniform element format tag to `Value` column header | Done |
| R0.8b | Tables | Auto-hide Hash `TTL` column when no loaded field expires | Done |
| R0.8c | Tables | Footer multi-select toggle + on-demand checkbox column | Done |
| R0.9 | Status bar | Move monospace from bar root to numeric values only | Done |
| R0.11 | Sidebar | Unify connection vs active tool row selection treatment | Done |
| R1.1 | Keyboard | Add `key_context` scopes for `KeyTree`, `KvTable`, `ValueEditor` | Done |
| R1.2 | Sidebar | Pin and reorder sidebar tool shortcuts | Done |
| R1.3 | i18n | Dev-only `ZEDIS_PSEUDO_LOCALE=1` runtime expander | Done |
| R1.4 | Standards | Audit 33 `.primary()` sites for single CTA per visible mode | Done |
| R2.1 | Modularity | Split files at/near 1,500 prod lines (`search_manager/render.rs` first) | Done |
| R2.2 | QA | Refresh `docs/agents/screenshots/` + `scripts/ui-screenshots.sh` | Done |
| R2.3 | Import | Parse AWS / GCP / Azure Redis CLI JSON exports | Done |
| R2.4 | Diagnostics | Local-only `ServerView` usage counter in `zedis-db` | Done |
| R2.5 | Backlog | Close `#155`, triage `#9`, track A3 leftovers & `#15` SignPath | Planned (maintainer) |

Suggested batches:
- **Batch 1 (no decisions, quick wins):** R0.1, R0.2, R0.9, R0.11
- **Batch 2 (no decisions, tree & tables):** R0.4, R0.7, R0.8a
- **Batch 3 (after maintainer decisions):** R0.3, R0.5, R0.6, R0.8b, R0.8c
- **Batch 4 (keyboard, discoverability, i18n):** R1.1, R1.2, R1.3, R1.4
- **Batch 5 (engineering & backlog):** R2.1, R2.2, R2.3, R2.4, R2.5
