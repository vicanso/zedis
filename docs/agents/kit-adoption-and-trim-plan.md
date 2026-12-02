# GPUI-Kit 0.12.0 Adoption & Feature Subtraction Plan

Aligned during the `/grill-with-docs` session (`2026-12-02`) to simplify Zedis's feature surface (reducing `ServerView` from 21 to 17) and migrate overlapping custom UI widgets/chrome to `gpui-kit 0.12.0` without regressing keyspace performance, desktop/web parity, or existing capabilities.

## Guiding Principles

- **Desktop first, dual-target parity (ADR 9)**: Every change compiles and passes on native desktop (`gpui-pre` & `gpui-fast`) and browser WASM (`make check-web`), with `Kbd::label` solving compile-time macOS keycap formatting differences.
- **Zero regression on hot paths & domain semantics**: Virtualized lists (`key_tree`, `kv_delegate`, `text_table`), semantic autocomplete (`bytes_editor` JSONPath LSP), multi-tab drag/middle-click (`src/root/tabs.rs`), and safety-critical dialog rules (`ZedisDialog`, `ZedisForm`) stay intact.
- **Four-phase execution**: Land each phase behind full verification gates (`make fmt`, `make check-locales`, `make check-layering`, `make check-web`, `make test`, `make lint-fast`, `make lint`) for clean review and commits.

---

## Phased Roadmap

### Phase 1: Feature Subtraction & `INFO` Panel Consolidation *(Done)*
1. **Remove `ServerView::Workbench`**:
   - Delete `src/views/workbench.rs`, `src/views/workbench/`, and `crates/zedis-db/src/workbench.rs`.
   - Remove `WORKBENCH_TABLE` from `crates/zedis-db/src/lib.rs` and `workbench_snippets` from `LocalDataBackup` / `ImportSummary` while preserving backward compatibility via `#[serde(default)]` (old backup JSON files containing `workbench_snippets` still import cleanly).
   - Remove `ServerView::Workbench` route, `ServerToolsAction::Workbench`, palette command, and `[workbench]` locale keys across all 8 locales. (`Terminal` Batch mode + `LuaScripts` cover command/script execution via dedicated connections.)
2. **Remove `ServerView::Benchmark` & Extract `MonitorReplay`**:
   - Delete `src/views/benchmark.rs` and `src/views/benchmark/`.
   - Extract `MonitorReplaySpeed`, `MonitorReplayEntry`, `MonitorReplayReport`, and `run_monitor_replay*` into `crates/zedis-connection/src/monitor_replay.rs`, and delete `crates/zedis-connection/src/benchmark.rs`.
   - Trim unused benchmark presets/config/comparison code from `crates/zedis-core/src/benchmark.rs`, retaining latency histogram & summary math used by Monitor replay.
   - Remove `ServerView::Benchmark`, live benchmark tests, stale `INCR` from `read_only_commands.rs` `WRITES`, palette/menu entries, and `[benchmark]` locale keys.
3. **Remove Lua `SCRIPT DEBUG` Step-by-Step Debugger**:
   - Delete `crates/zedis-connection/src/raw_connection.rs`, `crates/zedis-connection/src/lua_debug.rs`, and `src/views/lua_script_library/debugger.rs`.
   - Clean `raw_connection_for_debug`, `debug_node_config` / `single_node_config`, `open_tunnel_stream`, `debugs_lua_scripts()`, and debugger-specific live tests/locale keys.
   - Keep `LuaScripts` script library, editor, `SCRIPT EXISTS` probing, `KEYS`/`ARGV`, and `EVALSHA`/`EVAL` execution untouched.
4. **Consolidate `ServerLoad` + `ServerInfo` into `Metrics` Sub-Tabs**:
   - Move `src/views/server_load.rs` -> `src/views/metrics/command_stats.rs` and `src/views/server_info.rs` -> `src/views/metrics/raw_info.rs`.
   - Introduce `MetricsTab` (`Overview | CommandStats | RawInfo`) inside `ZedisMetrics`, lazily instantiating `ZedisServerLoad` / `ZedisServerInfo` on tab activation and dropping them on tab switch (stopping `INFO commandstats` polling cleanly when leaving `CommandStats`).
   - Map legacy route/deep-link names `"serverload"` and `"serverinfo"` to `ServerView::Metrics` + corresponding initial `MetricsTab`, and keep `⌘K` entries jumping directly to the matching tab.
5. **Sync docs & locales** across `locales/*.toml`, `README{,_zh}.md`, `docs/{FEATURES,WEB}{,_zh}.md`, `docs/{,zh/}index.html`, and `docs/agents/`.

### Phase 2: Icon & `crates/zedis-ui` Consolidation *(Done)*
- Retire `CustomIconName` (`src/assets.rs`) and 52 duplicate `assets/icons/*.svg` files in favor of `gpui_kit::assets::IconName`.
- Delete `ZedisHintBanner` (`crates/zedis-ui/src/hint.rs`) and replace callers with `gpui_kit::component::alert::Alert`.
- Delete unused `CardVariant::Action` dead code in `crates/zedis-ui/src/card.rs`; delegate `ZedisStatChip` styling to `Tag` and adopt `SelectableText` in `ZedisAboutPage`.

### Phase 3: View Visual Primitives Migration (`src/views/`) *(Done)*
- Replace hand-styled inline notices with `Alert`, hand-styled progress bars with `Progress`, hand-styled empty/disconnected states with `Empty`, hand-styled pills/dots with `Tag` / `Badge`, manual 1px hairlines with `Separator` / `ZedisDivider`, keycaps with `Kbd::label` / `Kbd`, destructive menu items with `PopupMenuItem::danger`, bounded popovers with `Popover::boundary`, and copyable diagnostic text with `gpui_kit::base::SelectableText`.

### Phase 4: Rich Interactive Components & Interaction/A11y Polish *(Done)*
- Migrate `expire_at_dialog.rs` time parsing -> `TimeField` (`jiff::civil`), removing unused `parse_clock_input`.
- Migrate `key_timeline_dialog.rs` snapshot diff & `config_editor/render.rs` `ConfigDiff` -> virtualized `Diff` (and `Empty` in `config_editor/render.rs`, removing orphaned `config_editor.param` key across all 8 locales).
- Migrate `persistence.rs` policy card and `features_dialog.rs` capability rows -> `DescriptionList`.
- Clean targeted interaction/a11y debt: `gpui_kit::base::Button` / `Button` for clickable controls (`key_timeline_dialog.rs`, `key_tag_dialog.rs`, `monitor/summary.rs`, `vector_set_editor.rs`), `.focus_trap(...)` on custom modal overlays (`command_palette.rs`, `recent_keys_palette.rs`, `shortcuts_overlay.rs`), `v_flex().flex_1().min_h_0()` wrappers, missing tooltip (`multi_search.rs`), `list_hover` hover states (`vector_set_editor.rs`, `geo_map.rs`), slot segment tooltips (`topology/cluster_slots.rs`), and `.primary()` reductions (`key_export.rs`, `slowlog_editor/commandlog.rs`, `servers/grid.rs`, `proto_editor.rs`, `script_editor.rs`, `unsupported_panel.rs`).
- Retain `src/views/terminal.rs` inline command suggestions (documented intentional exception alongside `bytes_editor.rs` JSONPath).

---

## Explicit Non-Migration Guardrails

| Component / Surface | Decision | Reason |
|---|---|---|
| `ZedisDialog` (`crates/zedis-ui`) | Keep | Enforces `.show_cancel(true)`, Cancel-first `.danger()` focus, and bodyless focus wiring |
| `ZedisForm` (`crates/zedis-ui`) | Keep | Enforces conditional field visibility, `fill_height()`, dialog footer hoisting, TSV paste |
| `ZedisTextTable` (`crates/zedis-ui`) | Keep | Specialized ring buffer, 3-mode sort, proportional `.fills()`, hover copy |
| `ZedisSelect` (`crates/zedis-ui`) | Keep | Lightweight `usize`-indexed `SelectItem` boilerplate reducer |
| `ZedisKvDelegate` / `KeyTypeBadge::plain` (`src/components/`) | Keep | Virtualized collection/key-tree hot paths at 60+ FPS over millions of keys |
| `src/root/tabs.rs` workspace tabs | Keep | `TabBar` lacks drag-to-reorder and middle-click close; add keyboard/a11y polish only |
| `src/views/bytes_editor.rs` JSONPath bar | Keep `Editor` | Uses semantic LSP `JsonPathCompletionProvider` |
| `src/views/terminal.rs` command suggestions | Keep inline list | Preserves shared Up/Down command history, immediate Enter execution, `Ctrl+R` reverse search, and per-row docs links |

---

## Progress Tracker

| Phase | Scope | Status |
|---|---|---|
| Phase 1 | Subtract Workbench, Benchmark (+ extract `MonitorReplay`), Lua Debugger; merge `ServerLoad` & `ServerInfo` into `Metrics` sub-tabs | Done |
| Phase 2 | Retire `CustomIconName` + `ZedisHintBanner` + `CardVariant::Action`; delegate `ZedisStatChip` to `Tag` | Done |
| Phase 3 | Migrate `src/views/` visual primitives (`Alert`, `Empty`, `Progress`, `Tag`/`Badge`, `Separator`, `Kbd`, `SelectableText`, `PopupMenuItem::danger`, `Popover::boundary`) | Done |
| Phase 4 | Migrate rich interactive widgets (`TimeField`, `Diff`, `DescriptionList`), overlay focus traps, & clean targeted interaction/a11y debt | Done |
