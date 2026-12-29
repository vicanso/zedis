# Gap Closure Plan

Written 2026-12-29. It follows the audit after `product-polish-plan.md` and `differentiation-plan.md` were marked complete. Trust and distribution items (Windows signing #15, Flathub #9, the CJK font check #45) are out of scope here. They wait on external parties.

Each step can be implemented, verified and reviewed on its own. Steps are grouped into batches at the end, and prerequisites are called out.

## Decisions (confirmed by the maintainer 2026-12-29)

1. **G1 / ADR 8 amendment approved:** write-back is reopened for exact-inverse wrappers only (gzip, zlib, zstd, Snappy framed, LZ4 frame / block, Base64 around UTF-8 text). Serialization formats (MessagePack, CBOR, BSON, PHP, Pickle, Java, Hessian2, Protobuf) stay read-only.
2. **Script viewers are not ported to the web build:** running account-supplied shell commands on the bridge host is a remote command execution surface. The web keeps its explanatory placeholder.
3. **G7.3 stays optional:** large-value writes from the web wait for a separate design review before any implementation.

## Rules every step follows

- **Desktop first (ADR 9):** a change made for the browser must not change desktop behavior. Gate at module > item > statement. Run `make lint` and `make check-web`.
- **Nothing in `src/` speaks Redis (ADR 10):** every new Redis operation lives in `crates/zedis-connection`, takes `&ServerDb`, returns a typed struct and gets a live test under `crates/zedis-connection/tests/live/` in the same change.
- **Command gates:**
  - Commands newer than 6.2 go in `tests/command_floors.rs` `GATED`, with a `floors::` constant or a `ServerCommand` probe.
  - Every sent command is either read-only (`read_only.rs`) or listed in `crates/zedis-connection/tests/read_only_commands.rs` `WRITES`.
  - **Version floors (ADR 1):** a new `Floor` names *both* flavors and comes from research on redis.io and valkey.io. Use `redis_only` only after confirming Valkey lacks the command.
- **Decoded views (ADR 8):** serialization formats (MessagePack, CBOR, BSON, PHP, Pickle, Java, Hessian2, Protobuf, …) stay read-only. G1 reopens write-back **only** for exact-inverse wrappers, under ADR 8's own three conditions.
- **File size:**
  - Don't grow files that are near 1,500 lines; extract into `<module>/*.rs`, never `mod.rs`.
  - Functions should be ≤ 120 lines.
  - Prerequisite refactors are listed in G4.
- **Locales:** all locale files stay key-identical (`make check-locales`). After G5 there are 10 of them.
- **UI:** load `.claude/skills/gpui-kit/SKILL.md`, `.claude/skills/gpui-kit-design-guides/SKILL.md` and `docs/agents/ui-design-standards.md`. Add a `#[gpui::test]` (`test_support::init_ui`) for every UI change.
- **Production safety:** writes go through the existing write paths, so the read-only mode, the Prod write window (ADR 14) and `danger_confirm.rs` apply unchanged.
- **Docs:** update `docs/FEATURES.md` + `docs/FEATURES_zh.md`, and `docs/COMPARISON*.md` where a row changes.
- **Gates:** `make fmt`, `make lint`, `make test`, plus `make check-web` / `make lint-fast` / `make deny` when relevant. Live tests: `make it-up && make it && make it-down`. Redis 8.2–8.10 features only run on the redis 8.10 lane (`REDIS_IMAGE=redis:8.10 make it-up`).
- Never commit. Offer a single-line conventional commit message.

---

## G0 — Doc and gate hygiene (small, first)

1. `docs/agents/differentiation-plan.md`: A1 (Lua debugger) and B1 (Benchmark) are marked Done, but both were removed on 2026-12-02 in `0c12c68c` (see `kit-adoption-and-trim-plan.md`). Change their status and tracker rows to "Removed 2026-12-02 (`0c12c68c`)". B2 keeps its replay, which now lives in `monitor_replay.rs`.
2. `docs/agents/view-catalog.md:~422` says `key_op_dialog.rs` does SINTER/SUNION/SDIFF/ZINTER/SINTERCARD. `KeyOpAction` (`key_op_dialog.rs:69-109`) and `key_ops.rs` have none of them. Delete the claim.
3. `src/states/server.rs:~583` has a stale comment ("the Lua debugger is not offered"). Remove it or reword it.
4. **Command-gate blind spot:**
   - The problem: `tests/command_floors.rs` (`commands_sent`) only sees a literal `cmd("X")`. Names picked at runtime, `cmd(if readonly { "FCALL_RO" } else { "FCALL" })` in `functions.rs:175` and the same pattern for `EVALSHA_RO` in `lua_script.rs:90`, escape the floor check.
   - The fix: extend the scanner so it collects every string literal inside a `cmd(` argument up to the matching `)`.
   - Then add the GATED entries it demands: `FCALL`/`FCALL_RO` → `floors::FUNCTIONS`, `EVALSHA_RO` → the existing eval-ro floor. Check the names in `floors.rs`.
   - Apply the same extension to `read_only_commands.rs` if it uses the same literal-only scan.
5. `docs/REDIS_VALKEY.md:5` lists `MSETEX` as a Valkey-side leftover, which contradicts `assets/commands.json` (Redis 8.4). Check valkey.io and correct the line.

---

## G1 — Write-back through compression and Base64 wrappers (Strings)

**Why:** this is the largest gap in `COMPARISON.md`. Tiny RDM, ARDM and Redis Insight let users edit a gzip-wrapped JSON value; Zedis shows it read-only. ADR 8 *deferred* compression write-back (it did not reject it) and gave three conditions for reopening it:
1. Never save from a truncated preview.
2. Re-encode with the exact detected variant.
3. Tell the user that the stored bytes will differ.

**Prerequisite:** G4.2 (split `src/states/server/value.rs`), so the new save branch lands in `value/save.rs` rather than a 1,300-line file.

**Scope (v1):**
- *Editable chains:* auto-detected chains (≤ 2 layers) made only of `Gzip`, `Zlib`, `Zstd`, `Snappy` framed, `LZ4` frame, `LZ4` block (size-prepended) and `Base64` (standard / URL-safe, padded / unpadded).
- *Inner payload:* must be UTF-8 text (`Text` / `Json` / `Xml` / `Yaml`).
- *Excluded, staying read-only:* Brotli (`brotli-decompressor` is decode-only), xerial Snappy, raw Snappy and raw deflate (manual View as only), any manual View as override, and any serialization inner format.

**Steps:**
1. **ADR:** append an "Amendment 2026-12 — exact-inverse wrappers are editable" section to `docs/adr/0008-decoded-views-are-read-only.md`. It lists the layers above, the three conditions and how each is met. Serialization formats stay "closed for good".
2. **`zedis-core` — keep the chain.** Today `PeeledLayer` / `WrapperKind` (`crates/zedis-core/src/codec/pipeline.rs:29,67`) are private, and only a display string survives (`format_wrapper_chain` :355). `peel_auto_compression` (`compression.rs:216`) also drops the variant: snappy framed vs xerial, LZ4 frame vs block.
   - Introduce `pub enum WrapperLayer { Gzip, Zlib, Zstd, SnappyFramed, SnappyXerial, Lz4Frame, Lz4Block, Base64 { url_safe: bool, padded: bool } }`.
   - Make the peel functions return it.
   - Add to `DecodedValue` (`format.rs:197`): `pub layers: Vec<WrapperLayer>` (outermost first), `pub inner_format: DataFormat` and `pub truncated: bool`.
3. **`zedis-core` — detect truncation.** `inflate_head_capped` (`compression.rs:188`) truncates silently at `MAX_DECOMPRESSED_BYTES` (32 MiB). Make it report truncation and propagate it into `DecodedValue.truncated`. Also set `truncated` when `pretty_json_value` (:114) clips strings, or when the preview is otherwise partial.
4. **`zedis-core` — encoder.** Create `crates/zedis-core/src/codec/encode.rs`:
   - `pub fn layer_is_encodable(&WrapperLayer) -> bool`
   - `pub fn encode_layers(layers: &[WrapperLayer], payload: &[u8]) -> Result<Vec<u8>, EncodeError>`, applying the innermost layer first.
   - Use the existing gzip/zlib encoder (`GzEncoder` / `ZlibEncoder`, default level), `snap::write::FrameEncoder`, `lz4_flex::frame::FrameEncoder` / `lz4_flex::compress_prepend_size`, the `base64` engines matching the variant, and `ruzstd::encoding::compress_to_vec` (only `Fastest` is implemented in ruzstd 0.9; it is a valid frame, and the bytes differing is already disclosed).
   - No new dependencies; all of it is pure Rust, so the web build gets it too.
   - Unit tests: a round trip for every layer and for two-layer chains (`base64 → gzip → json`); `decode(encode(x)) == x`; xerial and Brotli are reported as not encodable.
5. **GUI state.**
   - `RedisBytesValue` (`src/states/server/value/format.rs:77`) gets `wrapper_layers: Vec<WrapperLayer>` and `wrapper_editable: bool`.
   - Set `wrapper_editable` in `detect_and_update` / `apply_view_as_override` (`src/states/server/string.rs:157,171`), right where `script_editable` is set. It is true only when: view_as is Auto, there is no view_as error, `!truncated`, every layer is encodable and the inner format is UTF-8 text.
   - `is_text_editable` (`format.rs:153`) also returns true when `wrapper_editable`.
6. **Save.** Add a branch to `update_value` (currently `value.rs:1058`; after G4.2 it is in `value/save.rs`) for wrapped values:
   - Take the inner text. For JSON, reuse the existing `keep_stored_layout` path on the inner text.
   - Run `encode_layers`, then **verify in memory** that `decode_value(encoded)` yields the same inner text and layer chain. On a mismatch, abort with an error toast and write nothing.
   - Then `string_set` with the existing CAS baseline (`SET … IFEQ`), followed by `finish_string_save`, unchanged.
7. **UI notice.** When the editor is editing a wrapped value, show a muted single line in `src/views/bytes_editor/bars.rs` such as "Saves as gzip → JSON; the stored bytes will differ" (new locale key, every locale), built from the chain. No dialog and no toast.
8. **Tests:**
   - `#[gpui::test]` in the string tests: gzip+JSON is editable; a truncated value is not; MessagePack is not; Brotli via View as is not; a manual override is not.
   - A save test: editing a `base64 → gzip → json` value writes bytes that auto-decode to the new text with the same chain.
   - Extend `view_as_picker_decodes_handles_errors_and_persists_per_key` so it still asserts read-only under an override.
9. **Docs:** in `FEATURES*.md` (Decode Pipeline), say which wrappers are editable. Update the "Decoded write-back" row in `COMPARISON*.md`.

---

## G2 — Decoded write-back for collection elements (Hash / List / Set / ZSet)

**Why:** element edits always use raw bytes (`edit_form` in `src/views/kv_table/entry_panel.rs:879`). A Custom Decoder's `encode_command` and G1's wrappers work for Strings only.

**Prerequisites:** G1, and G4.4 (split `entry_panel.rs`, which is 1,219 production lines with a 210-line `edit_form`).

**Steps:**
1. `KvElement` (`src/states/server/element.rs:30`): record `layers`, `wrapper_editable` and `script_editable` from `decode_detail` (:100), using the same rules as G1. The script part is desktop only; on wasm the stub stays false.
2. In the entry panel, an element whose detail is decoded-editable seeds the edit form with the decoded text (`edit_text` :79) and shows the G1 notice line. A **Raw** toggle still lets the user edit the stored bytes as today (text or hex).
3. **Save:**
   - *Wrapper case:* `encode_layers` with the in-memory round-trip check, then the existing `dispatch_update_value` (`src/views/kv_table/dispatch.rs:344`) with the encoded bytes.
   - *Script case:* the encoder spawns a process, so run `ScriptManager::encode_for_key` (`crates/zedis-db/src/scripts.rs:337`) in a background task first. On failure show an error toast and write nothing. On success dispatch the bytes.
   - Hash field names and ZSet scores stay raw; only values and members are decoded.
4. **Tests:** a `#[gpui::test]` per type (gzip JSON hash value, gzip JSON list item); the script case behind `#[cfg(not(target_family = "wasm"))]`, reusing the fixtures of `detail_panel_runs_desktop_script_viewer_while_table_cell_stays_native`.
5. **Docs:** `docs/CUSTOM_DECODER*.md` (`encode_command` now applies in the element panel too), `FEATURES*.md`, `COMPARISON*.md`.

---

## G3 — Adopt newer Redis commands that add real value

A static scan found 35 commands newer than 7.0 in `assets/commands.json` that Zedis never sends. Five are worth adopting. The others are listed at the end with the reason they are skipped.

### G3.1 `DIGEST` in compare and migration verify (Redis 8.4)
- **Today:**
  - `compare_prefix` (`crates/zedis-connection/src/compare.rs:271`) and `verify_copied_keys` (:353) read full values and compare them as lossy text (`values_equal` :437).
  - Binary strings with U+FFFD end up `Unchecked` (:399-415).
- **Change:**
  - Add `floors::DIGEST`. Research Valkey: if it is absent there, use `redis_only("8.4.0")`.
  - Add `string_digests(&ServerDb, keys) -> Vec<Option<String>>` (pipelined; cluster-routed like the existing reads).
  - When both sides support `DIGEST` and the type is string, compare digests and skip the value transfer. Binary strings become a real Equal / Different result.
  - Otherwise use today's path.
- **Gates:** GATED `("DIGEST", "floors::DIGEST")`. It is already read-only in `read_only.rs`.
- **Live test (8.10 lane):** same value gives an equal digest; a different value differs; a missing key is nil; a binary identical string compares Equal.

### G3.2 `SET … IFDEQ` for large-string CAS (Redis 8.4)
- **Today:** `string_set` (`string_ops.rs:88-107`) sends the **whole loaded value** as the `IFEQ` argument (callers `value.rs:1165,1284`). That doubles the upload for big values and pushes against the web bridge limit.
- **Change:**
  - Compute the digest locally with XXH3-64 using `xxhash-rust` (feature `xxh3`; run `cargo info xxhash-rust`, then `cargo add`, then `make deny` and `make check-web`).
  - Add `pub fn value_digest(&[u8]) -> String` in `zedis-core` and reuse it in G3.5.
  - Give `string_set` a `CasBaseline::{Bytes(&[u8]), Digest(String)}` parameter. Use `Digest` when the server supports `floors::SET_IFDEQ` (research both flavors) and the value is ≥ 64 KiB (a named constant in `zedis-connection`). Otherwise keep `IFEQ` with bytes.
- **Live test:** the local `value_digest` equals the server's `DIGEST` for text and binary values; `IFDEQ` with a stale digest returns the conflict and with the right one it writes.
- **Re-plan if:** server `DIGEST` does not match local XXH3-64 (lowercase 16-hex).

### G3.3 Logical copy keeps hash-field TTLs (Redis 7.4 / Valkey 9.0)
- **Today:** `logical_copy.rs:242-283` only *counts* lost field TTLs (`CopyLoss::FieldTtls`). `hash_fields.rs:238-283` uses only `HTTL` / `HEXPIRE` / `HPERSIST`.
- **Change:**
  - Add `hash_field_expire_times_ms` (`HPEXPIRETIME`) and `hash_field_pexpire_at` (`HPEXPIREAT … FIELDS n …`) in `hash_fields.rs`.
  - When both source and target support `floors::HASH_FIELD_TTL`, read the absolute ms expiry and apply it after writing the fields. Report `FieldTtls` loss only when the target lacks support.
  - A field whose expiry has already passed is skipped, not written.
- **Gates:** GATED both with `floors::HASH_FIELD_TTL`; `HPEXPIREAT` goes in `WRITES`.
- **Live test:** copy between two dbs on the same server with field TTLs → the target fields carry them (± 1 s).

### G3.4 `XDELEX` with a reference policy when deleting stream entries (Redis 8.2)
- **Today:** `stream_delete` (`stream_ops.rs:476`) uses plain `XDEL`. `StreamRefPolicy` (:165) and `floors::STREAM_REF_POLICIES` already drive `XTRIM` (:489) and `XACKDEL` (:595); the trim dialog is in `stream_editor/dialogs.rs:488`.
- **Change:**
  - Add `stream_delete_with_policy(&ServerDb, key, ids, StreamRefPolicy) -> Vec<StreamDeleteOutcome>`, mapping the per-id reply codes.
  - Where supported, the entry delete confirm offers the same KEEPREF (default) / DELREF / ACKED `Select` as the trim dialog.
  - The result reports any ids left in place (for example "1 entry still pending, not deleted").
  - Unsupported servers keep `XDEL` and show no select.
- **Gates:** GATED `("XDELEX", "floors::STREAM_REF_POLICIES")` and `WRITES`.
- **Live test:** ACKED leaves a pending entry in place and deletes an acked one.

### G3.5 Guarded delete of the open string key (`DELEX … IFDEQ`, Redis 8.4)
- **Today:** `delete_key` (`keyspace.rs:214`, called from `src/states/server/key/mutations.rs:42`) is a plain `DEL`.
- **Change:**
  - Only for the editor's Delete of the currently open *string* key, and only when `floors::DELEX` is supported (research Valkey; note Valkey 9's `DELIFEQ key value` in the floor comment, but leave it out of v1): send `DELEX key IFDEQ <value_digest(loaded bytes)>`.
  - A reply of 0 means the value changed since it was loaded. Reload the key and show a notification ("Value changed since it was loaded; not deleted") with a "Delete anyway" action that sends a plain `DEL` through the normal confirm.
  - Tree and bulk deletes are unchanged.
- **Gates:** GATED plus `WRITES`. Live test for the match and mismatch cases.

### Not planned (and why)
- `EXPIRETIME` / `PEXPIRETIME`: local clock plus TTL is the better display under clock skew.
- `SORT_RO`: there is no SORT UI.
- `WAITAOF`: blocking, and no use case.
- `HGETEX` / `HGETDEL` / `MSETEX` / `INCREX`: no GUI workflow needs them.
- `SINTERCARD` / `ZINTERCARD` / `SDIFFCARD` / `SUNIONCARD`: there is no set-algebra dialog.
- `ARCOUNT` / `ARLEN` / `ARNEXT`: already covered by `ARINFO`.
- `ARGETRANGE` / `ARMGET` / `ARLASTITEMS` / `AROP`: low value; revisit with an array stats chip.
- `LMOVEM` / `BLMOVEM` / `HIMPORT` / `XIDMPRECORD`: none needed. `XIDMPRECORD` is internal.
- `SFLUSH`: experimental, absent on 8.0.3, risky.
- `TRIMSLOTS` / `BACKUP`: low value, and `REDIS_VALKEY.md` excludes BACKUP.

---

## G4 — Split oversized files (pure moves, no behavior change)

Moves keep every `ElementId` / test control ID and public name. Re-export moved items with `pub use` from the parent; `states.rs:140` glob-re-exports `server::value::*`, and `:139` re-exports `json_merge_diff`. One file per change, so each review is a clean move.

### G4.1 Move inline tests out (cheapest, largest effect)
For these files most of the size is inline tests. Move `#[cfg(test)] mod tests { … }` to `<file>/tests.rs` behind `#[cfg(test)] mod tests;`, following the precedent of `kv_table/tests.rs`. The path stays `foo::tests`, so `use super::*` keeps resolving.

| File | Total | Production | Tests |
|---|---|---|---|
| `src/root.rs` | 1859 | 685 | 1174 (the sidebar drag/resize tests at 1057–1323 go into `root/sidebar_resize.rs`'s own tests) |
| `src/views/sidebar.rs` | 1910 | 1122 | 788 |
| `src/views/key_tree/render.rs` | 1883 | 997 | 886 |
| `src/views/key_tree/delegate.rs` | 1861 | 901 | 960 |
| `src/views/key_tree/actions.rs` | 1823 | 780 | 1043 |
| `zedis-bridge/src/account_api.rs` | 1815 | 875 | 940 |
| `src/views/command_palette.rs` | 1746 | 1146 | 600 |
| `src/views/bytes_editor.rs` | 1700 | 683 | 1017 |
| `src/views/setting_editor.rs` | 1608 | 1098 | 510 |
| `src/views/metrics.rs` | 1561 | 931 | 630 |

### G4.2 `src/states/server/value.rs` (1,311 production lines; prerequisite for G1)
- 71–477: value data types → `value/data.rs`
- 487–673 + 870–895: `ModuleTypeId`, `intern_module_type`, `KeyType` and their tests → `value/key_type.rs`
- 998–1393: the write path (`update_value`, `finish_string_save`, `update_value_bytes`, view-mode / view-as, `json_merge_diff`, `merge_patch_is_faithful`) → `value/save.rs`
- The three test modules → `value/tests.rs`

### G4.3 `src/root.rs`: move non-wiring logic out of the entry shell
- `start_housekeeping` (149–188) → `root/housekeeping.rs`
- `export_diagnostics` (258–337) plus the wasm stub (340–344) → `root/diagnostics.rs`, gated at module level
- `diagnose_connection`, `on_sidebar_server_action` (389–433) and `sync_sidebar_health` (435–457) → `root/sidebar_actions.rs`
- `persist_window_state` / `keep_focus_in_page` (459–504) → `root/desktop.rs` plus a wasm twin
- `rebind_palettes` / `project_active_tab` (349–387) and the pending-new-tab block of `prepare_frame` (615–684) → `root/tabs.rs` (`open_pending_new_tab`); the notification / config-recovery part → `root/overlays.rs`
- Keep the cfg(test) imports of `SIDEBAR_RESIZE_HANDLE_ID` / `WORKSPACE_NEW_TAB_ID`; the tests read the private `tabs` / `active_tab`.

### G4.4 `src/views/kv_table/entry_panel.rs` (1,219 production lines; prerequisite for G2)
Split `edit_form` (879, 210 lines) into per-type form builders in `entry_panel/form.rs`, and move the detail and preview code (`refresh_element_detail` :250, `apply_decoded_detail` :322) into `entry_panel/detail.rs`.

### G4.5 Long functions (≤ 120 lines each after the split)

| Function | File | Lines |
|---|---|---|
| `render` | `command_palette.rs` | 300 |
| `new` | `key_tree.rs` | 280 |
| `render` | `setting_editor.rs` | 260 (split per section at its `// —` markers) |
| `new` | `bytes_editor.rs` | 256 (`subscribe_server_state` / `build_code_editor` / `build_json_tree` / `build_jsonpath_bar`) |
| `render` | `metrics.rs` | 236 |
| `render_item` | `key_tree/delegate.rs` | 222 |
| `update_key_tree` | `key_tree.rs` | 211 |
| `edit_form` | `entry_panel` | 210 (handled in G4.4) |
| `refresh_redis_info` | `stat.rs` | 196 (split into DBSIZE / INFO / cluster-persistence phases) |
| `on_tree_action` | `key_tree/actions.rs` | 195 |
| `render_keyword_input` | `key_tree/render.rs` | 180 |
| `convert_metrics_to_chart_data` | `metrics.rs` | 175 |
| `render_server_list` | `sidebar.rs` | 152 |

### G4.6 Remaining large modules (production lines)

| File | Production | Split |
|---|---|---|
| `crates/zedis-connection/src/search.rs` | 1,195 | `search/{types,index,query,parse}.rs`; keep the names re-exported at `lib.rs:346` and the `pub(super)` helpers used by `cursor` / `hybrid` |
| `src/states/server/stat.rs` | 1,179 | `stat/{info,cache,alerts,heartbeat}.rs`; keep `evaluate_alert_sample_for_test` |
| `src/views/keyspace_notifications.rs` | 1,240 | — |
| `crates/zedis-connection/src/config.rs` | ~1,210 | — |
| `src/views/sidebar.rs` | — | `sidebar/{rows,look,navigation}.rs` |
| `src/views/command_palette.rs` | — | `command_palette/{items,build,execute,render}.rs` |
| `zedis-bridge/src/account_api.rs` | — | `account_api/{onboarding,own,admin,invites}.rs`; keep `routes()` / `authorize_admin` `pub(crate)` |

---

## G5 — Traditional Chinese (`zh-TW`) and Korean (`ko`)

**Why:** CJK users are a core audience. A `zh_TW` system locale currently maps to Simplified `zh`, and `ko` maps to English.

**Steps:**
1. **Files:** `locales/zh-TW.toml` and `locales/ko.toml`, with the same 3,341 keys as `en.toml`. `build.rs` and `tests/locale_keys.rs` pick new files up automatically.
   - *zh-TW:* derive from `zh.toml` using OpenCC `s2twp` if it is installed (`opencc -c s2twp.json`); otherwise translate by hand. Review the Taiwan terms: 伺服器, 資料庫, 檔案, 預設, 設定, 網路, 記憶體, 資訊, 程式, 軟體, 連結, 螢幕, 叢集.
   - *ko:* translate from `en.toml` section by section.
   - *Both:* keep every `%{placeholder}`, every TOML escape and the key order. Add a test in `tests/locale_keys.rs` asserting that every locale's value has the same `%{…}` set as `en`.
2. **Every list of the locales:**
   - `src/states/app.rs:420` `SUPPORTED_LOCALES`
   - `src/states/app.rs:121-140` `LocaleAction` (add `ZhTw`, `Ko`)
   - `src/root/handlers.rs:61-73` `on_locale`
   - `src/views/title_bar.rs:265-274` (native names "繁體中文", "한국어")
   - `src/views/setting_editor.rs:93-102` `LOCALES` / `locale_to_index`
   - `src/i18n_loader/web.rs:28` `WASM_LOCALES` (becomes 10)
   - `zedis-web/www/index.html:186` `SUPPORTED_LOCALES`, and fix the regex at ~193, `locale = "([a-z]+)"`, so it accepts `zh-TW`
   - `src/helpers/ai.rs:50-60` `language_name` ("Traditional Chinese (Taiwan)", "Korean")
   - The test lists at `i18n_loader.rs:388`, `update_prompt.rs:541`, `danger_confirm.rs:449/543/574`
3. **System detection:** `language_from_system_locale` (`app.rs:423-436`) and the web first-run (`navigator.language` in `index.html`) map `zh` with region TW/HK/MO or script `Hant` to `zh-TW`, other `zh` to `zh`, and `ko*` to `ko`. Update the tests at `app.rs:1308-1313`.
4. **Fonts:** in `src/helpers/font.rs:155-173`, add Windows `Microsoft JhengHei UI` and Linux `Noto Sans CJK TC` after the existing faces. Korean already has Malgun Gothic and Noto Sans CJK KR.
5. **`config_editor.rs:248/292`:** `locale().starts_with("zh")` gives zh-TW the Simplified config docs. That is acceptable for v1; leave a code comment.
6. **Docs:** a language note in `README.md` / `README_zh.md` only. The other docs stay en/zh.
7. **Checks:** `make check-locales`, `make check-web`, and a `#[gpui::test]` that switches to each new locale and renders the settings page.

---

## G6 — SSH `ProxyJump` chains (multi-hop)

**Today:**
- The connection keeps one `ssh_jump: Option<String>` (`crates/zedis-connection/src/config.rs:279-282`).
- `resolve_jump_target` (`ssh_tunnel/target.rs:99-128`) keeps only the first hop of `a,b,c` and warns "ProxyJump chains are not supported".
- `SshSession { handle, _jump: Option<SshHandle> }` (`ssh_tunnel.rs:115-121`).
- russh 0.67.1 chains through `channel_open_direct_tcpip` + `connect_stream` (`ssh_tunnel.rs:184-270`).

**Steps:**
1. **Config:** `ssh_jump` accepts OpenSSH `-J` syntax, `[user@]host[:port][,…]`. There is no schema change. Validate each hop in `config/form.rs:172`. The cap is `MAX_SSH_HOPS = 4`.
2. **Resolution:**
   - Replace `resolve_jump_target` with `resolve_jump_chain -> Vec<SshTarget>`.
   - Resolve each hop against `~/.ssh/config` like `ssh` does (Host alias, HostName, User, Port, IdentityFile per hop).
   - Treat `ProxyJump none` as no jump.
   - The form still wins over the config (ADR 3).
   - Unit tests in `target.rs` and `crates/zedis-core/src/ssh_config.rs`.
3. **Tunnel:**
   - Connect hop 1 over TCP. For each next hop, open `direct-tcpip` to it, `connect_stream` and authenticate. Finally open the forward to Redis.
   - `SshSession { handle, _jumps: Vec<SshHandle> }`.
   - `cache_id` covers the whole chain.
   - Host-key fingerprint confirmation runs for each hop through the existing flow.
4. **Diagnostics:** per-hop stages in `diagnostics.rs` ("SSH hop 2/3").
5. **Form copy:** `servers.ssh_jump_placeholder` becomes `user@bastion1,bastion2:2222` in every locale.
6. **ADR 3:** amend "ProxyJump one hop" to "chains up to 4 hops".
7. **Live test** (`crates/zedis-connection/tests/live/transport.rs`, `ZEDIS_IT_SSH*` env): the host sshd allows forwarding, so chain `127.0.0.1:16390,127.0.0.1:16390` to the target `127.0.0.1:16389`.

---

## G7 — Web build gaps

The Lua debugger is not a web gap: it was removed from the product in `0c12c68c`.

**Not planned:** script viewers (Custom Decoder) on the bridge. They would spawn shell commands on the bridge host from account-supplied config, which is a remote command execution surface. Keep the placeholder, and state the reason in `FEATURES*.md` "What the Browser Leaves Out".

### G7.1 Sentinel administration on the web
- **Today:**
  - `pub mod sentinel` is native-only (`crates/zedis-connection/src/lib.rs:27-28`; `sentinel_watch.rs:24-114`).
  - The view gates are at `src/views/topology.rs:91` and `:440-446`.
  - State is in `src/states/server/sentinel.rs:36-70`.
  - Each operation dials the sentinels directly (`open_seed_endpoint`).
- **Bridge:** add `zedis-bridge/src/api/sentinel.rs` with `/v1/servers/{id}/sentinel/{op}` routes, following `kill-script` (`api/entries.rs:553`): authorize → visible_server → audit → call `zedis_connection::sentinel::*` on the bridge.
  - *Reads* (masters, replicas, sentinels, ckquorum, info) are open to read-only accounts (observation, like the Pub/Sub precedent).
  - *Writes* (failover, set, reset, remove, monitor) need a full account, `refuse_read_only_on`, and the lock's answer on a Prod or write-locked entry, the same rule as MONITOR.
- **Client:** `crates/zedis-connection/src/sentinel_web.rs` mirrors the native public signatures over the bridge carrier, swapped in the same way as `subscription_web.rs`. Remove the view and state gates.
- **Live updates:** `sentinel_watch` is out of scope; the web refreshes on a `pacing.rs` interval.
- **Tests:** bridge route tests (auth, read-only refusal, audit line) and `make check-web`.
- **Docs:** `FEATURES*.md`, `docs/WEB*.md`, and an ADR 9 amendment line.

### G7.2 Binary `.zedis-dump` export and import on the web
- **Today:** `DumpHeader` / `DumpReader` / `DumpWriter` are native-only. Binary specs, runners and sinks are gated in `src/states/transfer.rs:19,36-40,45-46,356,370`.
- **Change:**
  - Make the format code generic over `std::io::Read` / `Write`, and ungate it if it only needs a path for file opening.
  - Add wasm `Memory` sinks and sources: export is a browser download, import goes through the file picker, with the same 64 MB cap as JSON/CSV.
  - The `RESTORE` writes go through the existing batch splitting (`batch.rs`).
- **Tests:** a round-trip unit test of the format over `Vec<u8>`, and `make check-web`.

### G7.3 (Optional; design review before starting) Values above ~1.5 MB from the web
- `BRIDGE_MAX_VALUE_BYTES` (≈ 1.5 MB, `crates/zedis-connection/src/bridge/carrier.rs:52-57`) comes from the 2 MiB body limit (`zedis-bridge/src/api.rs:218`).
- **Sketch:**
  - Staged blobs: `POST /v1/blobs` → token (per-account cap of 64 MB, 5 min TTL), `PUT /v1/blobs/{token}/{seq}` chunks.
  - A carrier argument `BlobRef(token)` that the bridge substitutes before running an allow-listed write (`SET`, `HSET`, `RPUSH`/`LSET`, `SADD`, `ZADD`, `RESTORE`), so the write stays a single atomic command.
  - The audit log records the size, never the value.
- Hand back for a design decision before implementing.

---

## Batches

| Batch | Steps | Depends on |
|---|---|---|
| 0 | G0 | — |
| 1 | G4.1, G4.2, G4.4 | — |
| 2 | G1 (+ ADR 8 amendment) | G4.2 |
| 3 | G3.1, G3.2, G3.5 (shared `value_digest`) | — |
| 4 | G3.3, G3.4 | — |
| 5 | G2 | G1, G4.4 |
| 6 | G6 | — |
| 7 | G5 | — |
| 8 | G7.1, G7.2 (G7.3 after review) | — |
| 9 | G4.3, G4.5, G4.6 | — |

## Progress tracker

| Step | Area | Summary | Status |
|---|---|---|---|
| G0 | Docs / gates | Stale plan rows, view-catalog, comment, gate blind spot, REDIS_VALKEY MSETEX | Done |
| G1 | Decoders | Editable gzip / zlib / zstd / snappy / lz4 / base64 wrappers on Strings (ADR 8 amendment) | Pending |
| G2 | Decoders | Decoded write-back in the element panel (wrappers + `encode_command`) | Pending |
| G3.1 | Commands | `DIGEST` in compare / verify | Pending |
| G3.2 | Commands | `SET … IFDEQ` for large-string CAS | Pending |
| G3.3 | Commands | Logical copy keeps hash-field TTLs | Pending |
| G3.4 | Commands | `XDELEX` reference policy on entry delete | Pending |
| G3.5 | Commands | `DELEX … IFDEQ` guarded delete of the open key | Pending |
| G4.1 | Refactor | Move inline tests out into `<module>/tests.rs` | Done |
| G4.2 | Refactor | Split `src/states/server/value.rs` (`data.rs`, `key_type.rs`, `save.rs`, `tests.rs`) | Pending |
| G4.3 | Refactor | Split non-wiring logic out of `src/root.rs` | Pending |
| G4.4 | Refactor | Split `src/views/kv_table/entry_panel.rs` (`form.rs`, `detail.rs`) | Pending |
| G4.5 | Refactor | Split remaining long functions (≤ 120 lines each) | Pending |
| G4.6 | Refactor | Split remaining large modules | Pending |
| G5 | Locales | zh-TW and ko | Pending |
| G6 | Connections | SSH ProxyJump chains (≤ 4 hops) | Pending |
| G7.1 | Web | Sentinel administration via bridge | Pending |
| G7.2 | Web | Binary `.zedis-dump` export / import | Pending |
| G7.3 | Web | Large values via staged blobs (optional) | Optional — design review before starting |
