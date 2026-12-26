# Product Polish Plan

Written 2026-12-13 at `main` @ `73f61785` (just after v0.19.0). Sources: an audit of the first-run flow in code, screenshots of a release build launched with an isolated `ZEDIS_CONFIG_DIR` and connected to a local Redis, a source-level comparison of value decoders against Another Redis Desktop Manager (ARDM), Tiny RDM and Redis Insight, and every GitHub issue filed by someone other than the maintainer (#7–#311).

Each item can be implemented, verified and reviewed on its own. Items are ordered by expected impact on whether a new user stays.

## Why this plan exists

The project has 2,271 stars, 64 forks and about 43k release downloads, 13 months after the first commit (public since about January 2026). Star growth stopped after the launch spike. **Missing features are not the main cause.** Zedis already covers more than ARDM (~35k stars), Tiny RDM (~13k) and Redis Insight (~9k) in almost every area: observability, safety, Valkey support, the web build, MCP and module viewers.

What drives users away is the **first five minutes**, and the issue tracker shows it:

| Signal | Issues | What it means |
|---|---|---|
| "I can't switch DB" | #13, #65, #88, #89, #126, #310 (**six reports**) | The DB selector is a muted `DB: 0 ▾` text in the bottom status bar, and it disappears when `CONFIG GET databases` is blocked and the instance is empty |
| "Fewer decoders than other clients… a value I can't read is a deal-breaker" | #300 | No manual "view as" picker; Deflate, Brotli, LZ4 frame and schema-less Protobuf are missing |
| Blocked by Windows Defender | #15 (open since January) | Windows builds are unsigned (SignPath production certificate still pending) |
| Blurry fonts on Windows | #45 | No CJK font fallback is configured |
| Small papercuts | #280 (no keyboard confirm), #285 (preference not remembered), #311 (sidebar not resizable, fixed in `73f61785`) | Basic habits broken |
| Linux packaging | #9 (open), #155 (FlatPark package exists, not in the README) | Distribution gaps |

Most users who hit these do not open an issue; they uninstall. **Until the P0 and P1 items below are done, do not add new panels.** Any capacity goes to this plan.

## Evidence: first run today

![Empty config: a welcome dialog over an empty state with the same call to action, plus an update toast](./screenshots/polish-first-run-empty.png)

![First connect: the welcome dialog is still open, plus the shortcut guide card, a "Connected" toast, and the DB selector at the bottom left](./screenshots/polish-first-connect.png)

These were taken from a release build made 2026-12-12, just before v0.19.0. Things to notice:
- On an empty config there are three surfaces at once: the welcome dialog, the empty-state hero and the update toast.
- After the first connect, the welcome card is still open on top of the shortcut guide card and the first-connect toast.
- The DB selector sits at the bottom left and reads as plain text.

## Rules every step follows

- **Desktop first (ADR 9):** a change made for the browser must not change desktop behavior. Gate at the widest level (module > item > statement). Run `make lint` and `make check-web`.
- **Nothing in `src/` speaks Redis (ADR 10):** every new Redis operation lives in `crates/zedis-connection`, takes `&ServerDb` and gets a live test under `crates/zedis-connection/tests/live/`. Register new commands in `tests/command_floors.rs` and `crates/zedis-connection/tests/read_only_commands.rs`.
- **Decoded views stay read-only (ADR 8).** This plan adds new ways to *read* values and no new write paths. Competitors write back MessagePack, gzip and similar formats; ADR 8 explains why Zedis does not. Reopening that is a separate ADR decision for the maintainer, outside this plan.
- **UI standards:** load `.claude/skills/gpui-kit/SKILL.md`, `.claude/skills/gpui-kit-design-guides/SKILL.md` and `docs/agents/ui-design-standards.md` before any UI work. Use one popup surface, no stacked overlays, `Sizable` `.small()` in toolbars, domain `ElementId`s and tooltips on icon buttons. Check in light and dark, at the minimum window size (960×600) and with an enlarged UI font.
- **File size:** do not grow files that are near the 1,500-line ceiling. `src/views/bytes_editor.rs` (~1,643 lines including tests), `src/views/servers.rs`, `src/states/server/value.rs` and `src/views/key_tree.rs` get new code only in new `<module>/*.rs` submodules.
- **Locales:** every UI string goes into all 8 `locales/*.toml` files (`make check-locales`).
- **Tests:** add a `#[gpui::test]` for every UI change, using `test_support::init_ui`. Add unit tests in `zedis-core` for every decoder.
- **Docs:** update `docs/FEATURES.md` and `docs/FEATURES_zh.md` (and the READMEs for headline changes). Keep the English and Chinese files in sync.
- **Gates:** `make fmt`, `make lint`, `make test`, plus `make check-web` / `make lint-fast` / `make deny` when relevant. Never commit; offer a single-line conventional commit message.

---

## P0 — The first five minutes

### P0.1 Put the DB switcher where people look for it
- **Why:** six separate issues. It is the most-reported problem in the project's history.
- **Current code:**
  - The status bar selector is a chrome-less `Select` with `appearance(false)` that renders muted mono `DB: 0 ▾` text (`src/views/status_bar/server_status.rs:248-277`). It renders only when there is more than one DB (`:248`). The `DB:` label is hard-coded and not localized (`src/views/status_bar.rs:687`).
  - The title bar shows `db N` but it is not clickable (`src/views/title_bar.rs:468`).
  - The command palette has no DB entry (`src/views/command_palette.rs`).
  - When `CONFIG GET databases` is blocked and `INFO keyspace` lists nothing, the probe returns 1 (`crates/zedis-connection/src/manager/pool.rs:376-421`), so the selector disappears. The only way out is the "Databases" field on the form's Advanced tab (`src/views/servers/form.rs:371-374`).
  - Per-DB key counts in the dropdown already exist (`status_bar.rs:197-245`).
- **Change:**
  1. Add a compact DB `Select` (`.small()`, showing e.g. `db0`, with key counts in the rows, the same data source as the status bar) as the **leftmost control in the key-tree header row**, before the filter input (`src/views/key_tree/render.rs:352-519`). Put it in a new file `src/views/key_tree/db_select.rs` and share the row-building code with the status bar selector; do not duplicate it.
  2. Keep the status bar selector. Localize its `DB:` label through a new `status_bar.db_label` key.
  3. Add command palette entries "Switch to database N" for each known DB, plus "Switch database…", which focuses the new select.
  4. **Unknown DB count:** when the count came from the fallback path (the probe could not read `databases`), still show the select. Its options are the DBs seen in `INFO keyspace`, plus a final **"Other database…"** row. That row opens a small dialog with a numeric input; on submit, switch through the existing DB-change path, and surface a `SELECT` error (e.g. `ERR DB index is out of range`) as an inline form error. The connection crate must report whether the count is *known* or a *fallback*: add a field to the probe result rather than overloading `1`. If the probe result type changes, update its live test.
  5. Cluster: hide the select where only db 0 exists (Redis Cluster), exactly as the status bar does today. Valkey 9 multi-db cluster keeps working through the existing capability check.
- **Acceptance:**
  - With 16 DBs, the select is visible at the top of the key tree. Switching from it, from the status bar or from the palette all reach the same state.
  - On a server whose `CONFIG` is denied (test with an ACL user on the temp server at port 46379: `ACL SETUSER nocfg on >pw ~* +@all -config`) and whose keyspace is empty, "Other database…" lets the user open db 3.
  - At a 960 px window width and the minimum key-tree width (330 px), the header row does not overflow. Check with a screenshot.
- **Tests:** a `#[gpui::test]` for the header select (renders when DBs > 1, renders with "Other database…" for a fallback count). A live test in `crates/zedis-connection/tests/live/` for the known-vs-fallback probe flag.

### P0.2 One onboarding surface at a time
- **Current code:**
  - On an empty config, the welcome dialog (`src/dialogs.rs:56-68`, opened from `src/root.rs:652-659`) covers an empty state that already has "Add connection" and "Import connections" (`src/views/servers.rs:410-480`). Its only button, "Get started", just closes it.
  - The update toast appears at the same time.
  - After the first connect, the first-connect toast (`src/states/server/connect.rs:190-204`) repeats the shortcuts that the editor guide card already shows (`src/views/editor/render.rs:851-1055`).
- **Change:**
  1. Remove the modal welcome dialog. Move its three steps into the empty-state hero as a muted three-line list under the two buttons: connect, browse with auto-decode, ⌘K / Tools. Remove `open_welcome_dialog` and its `pending_welcome` plumbing. Keep the `HINT_WELCOME` constant only if something still reads it; otherwise delete it and its locale keys (`hints.welcome_*`) from all 8 files. Update the test in `src/root.rs:935-948`.
  2. On a first launch (empty config), suppress the "New version available" toast. The title-bar update chip stays.
  3. Drop the first-connect toast. Add one line to the editor guide card: "All panels: Tools menu (☰ in the status bar) or ⌘K". The wording must match whatever P2.1 ships.
  4. The guide card is a fixed 480 px wide (`editor/render.rs`). Make it `max_w` and responsive so it does not overflow the editor pane at the minimum window width.
- **Acceptance:** on an empty config, only the empty-state hero is visible, with no dialog or toast. After the first connect, exactly one onboarding surface (the guide card) is visible. Screenshots in light and dark at 960×600.

### P0.3 Empty-state copy and migration prompt
- **Current code:**
  - `servers.empty_hint` (`locales/en.toml:324`) mentions only Redis Insight and Zedis. The importer also accepts ARDM `connections.ano`, Tiny RDM `connections.yaml`, `redis://` / `rediss://` / `valkey://` URIs and share tokens (`en.toml:292`, `src/views/servers.rs:662-696`).
  - The import button uses the `Asterisk` icon; the toolbar import button uses `Upload` (`src/views/servers/grid.rs:139`).
- **Change:** rewrite `empty_hint` in all 8 locales to name Another Redis Desktop Manager, Tiny RDM, Redis Insight and a `redis://` URI. Switch the icon to `Upload`. This prompt is the main switching hook for users of other clients.

### P0.4 Quick connect, and saving connects
- **Current code:**
  - Name is required in the Add form even when Host is typed by hand; only a pasted URI fills it (`src/views/servers/form.rs:127-177`, `:150-160`).
  - A missing name produces a hard-coded English "Server name is required" toast (`src/states/app/servers.rs:~377`).
  - Saving a new server does not connect (`form.rs:111-121`).
- **Change:**
  1. Name becomes optional. When empty on save, default it to `host:port` (or the socket path / first seed for cluster input). The hard-coded toast goes away; if any validation message remains, localize it.
  2. When the user adds a **new** server (not when editing), open it right after saving: the same action as clicking its card.
  3. Add a single-line "Quick connect" input to the empty-state hero (placeholder: `127.0.0.1:6379 or redis://…`, Enter to connect). It parses through the existing URI/host parser, creates a saved server named as in (1), and opens it. On failure, show the existing connect-failure pane (Reconnect / Edit / Diagnose).
- **Acceptance:** from a fresh config, typing `127.0.0.1:6379` + Enter shows the key tree in one step. Add-form → Host only → Save opens the server.

### P0.5 Move "Default database" to the General tab
- **Current code:** the per-connection default DB (#126) lives on Advanced, tab 4 of 6 (`form.rs:375-379`). The General tab has 7 fields (`form.rs:246-268`).
- **Change:** move the Default database field to General, after Port. Keep the semantics (empty = reopen the last used DB). Fix `docs/agents/view-catalog.md`, which wrongly says it is already on General.

### P0.6 Keyboard confirm for destructive dialogs, without losing safety
- **Current code:** `.danger()` dialogs focus Cancel, so Enter closes them with no feedback; Tab then Enter confirms (`crates/zedis-ui/src/dialog.rs:260-272`, `src/views/danger_confirm.rs:163-181`). #280 complained. Prod uses `TypedConfirm` (`danger_confirm.rs:131-143`).
- **Change:** keep focus on Cancel. Add **⌘↩ / Ctrl+↩** as "confirm" in `.danger()` dialogs, and show it on the danger button with a `Kbd` hint (on wasm use `humanize_keystroke`, per the `Kbd` caveat in AGENTS.md). `TypedConfirm` behavior does not change: Enter or ⌘↩ work only after the name matches. Put this in `zedis-ui` so every danger dialog gets it.
- **Tests:** a `#[gpui::test]` showing that ⌘↩ triggers `on_ok` and plain Enter does not.

---

## P1 — Make every value readable

Decoder gap summary (verified in source on 2026-12-13; A = auto-detect, M = manual only, RO = read-only):

| Format | Zedis | ARDM | Tiny RDM | Redis Insight |
|---|---|---|---|---|
| Manual "view as X" picker | **no** (Auto / Plain / Hex only) | yes | yes | yes (only mode) |
| Deflate / zlib | **no** | A | M | per-DB setting |
| Brotli | **no** (script-viewer example only) | A (trial) | M | per-DB setting |
| LZ4 frame (`04 22 4D 18`) | **no** (size-prepended block only) | no | A | per-DB setting |
| Protobuf without a schema | **no** (`.proto` binding only) | A (rawproto) | no | M |
| float32 / float64 vector view | **no** | no | no | M |
| Custom decoder on Hash / List / Set / ZSet elements | **no** (String only) | yes | yes | n/a |
| Java serialization, PHP, pickle (protocol 2+), CBOR, BSON, JWT, images, two-layer wrapper peeling | yes | partial | partial | partial |

Zedis leads on format breadth. It loses on **control**: when auto-detection skips a value, the user has no way to say "this is X".

Code map:
- `DataFormat`: `src/states/server/value.rs:62-101`
- Detection: `detect_format` at `value.rs:215-260`
- Pipeline: `detect_and_update` at `src/states/server/string.rs:484`
- Wrapper peeling: `peel_one_wrapper` / `peel_wrappers` at `string.rs:234/286`
- Text pass: `decode_text` at `string.rs:204`
- Collection elements: `decode_element` at `src/states/server/element.rs:121` (skips the proto and script viewers)
- Codecs: `crates/zedis-core/src/codec/`
- View-mode bar: `src/views/bytes_editor/bars.rs:23-73`

### P1.1 Manual "View as" picker
- **Change:**
  - Next to the Auto | Plain | Hex group (`bytes_editor/bars.rs`), add a `Select` / `DropdownMenu` "View as". It lists every decoder the build has: JSON, XML, YAML, MessagePack, CBOR, BSON, Java, Pickle, PHP, JWT, URL, Base64, gzip, zlib/deflate (P1.2), raw deflate, Brotli (P1.4), zstd, Snappy framed, Snappy raw, LZ4 block, LZ4 frame (P1.3), Protobuf raw (P1.5), float32 LE vector, float64 LE vector (P1.6), Unix timestamp.
  - Picking one runs that decoder on the raw bytes. Compression entries then run the normal auto pipeline on the result.
  - If the decoder fails, show an inline error ("Not valid MessagePack: <reason>") and keep the hex dump.
  - The same picker appears in the collection element detail panel.
  - The choice is **session-scoped per key** for v1. "Auto" returns to detection.
  - New code goes in `src/views/bytes_editor/view_as.rs`, with the dispatch logic in `zedis-core` (`codec/mod.rs`, a `decode_as(format, bytes)` function), so it is unit-testable and the web build gets it for free.
- **Constraints:** read-only output (ADR 8). The `Auto` / `Plain` / `Hex` labels are hard-coded English today (`bars.rs:60`, `ViewMode::as_str()`); localize them in the same change.
- **Follow-up (shipped in v2):** Persist a `"View as"` rule by key pattern (exact / prefix / suffix / regex) per server in `crates/zedis-db/src/view_as_rules.rs`, reusing `MatchMode` from `protos.rs` (`ensure_schema`, `move_local_records` for `Exact`, `backup`, and `page_data`), with precedence `manual session override > matched persisted rule > proto/script viewer > auto-detect`.

### P1.2 zlib auto-detect + raw deflate (manual)
- zlib: 2-byte header with `CMF & 0x0F == 8` and `(CMF*256+FLG) % 31 == 0` (common first bytes `78 01/5E/9C/DA`). Peel it as a wrapper like gzip, so the payload goes through the normal pipeline. Raw deflate has no magic, so it is manual only (P1.1).
- `flate2` is already a dependency (`Cargo.toml:88`): use `ZlibDecoder` / `DeflateDecoder`. Apply the same decompressed-size cap as gzip (find the existing gzip cap in `string.rs` and reuse it, to prevent decompression bombs).
- Tests: zlib-wrapped JSON detects as `zlib → json`; random bytes that start with `78 9C` but fail to inflate fall through without an error.

### P1.3 LZ4 frame format
- `lz4_flex` is already a dependency with default features off (`Cargo.toml:111-115`). Enable its `frame` feature (check it with `cargo info lz4_flex`, and confirm `make check-web` still compiles). Detect by the magic `04 22 4D 18` (`infer` already labels it `application/x-lz4`, but `detect_format` currently maps it to `Bytes`). Peel it as a wrapper. Same size cap.

### P1.4 Brotli (manual, guarded trial)
- There is no magic, so it is manual through P1.1 only, matching Tiny RDM, which disabled Brotli auto-detect. Use a pure-Rust crate (check candidates `brotli-decompressor` / `brotli` with `cargo info`; it must compile for `wasm32-unknown-unknown` and pass `make deny`). Apply the size cap.

### P1.5 Protobuf raw wire decode (no schema)
- A strict walker in `crates/zedis-core/src/codec/protobuf_raw.rs`: read varint tags; wire types 0/1/2/5 (and 3/4 groups); recurse into length-delimited fields when they parse fully as a message; otherwise show them as UTF-8 text when printable, or as hex. It must consume every byte.
- Output is JSON-like with field numbers as keys (`{"1": 42, "2": {"1": "abc"}}`), labelled `protobuf (raw)`.
- **Auto-detect only when all of these hold:** the value is not valid UTF-8, its length is > 10, the strict walk succeeds, and no `.proto` binding matched. Otherwise it is manual through P1.1. A registered `.proto` binding always wins.
- It also covers Protostuff-encoded values. Note in FEATURES.md that this mapping is best-effort.
- Tests: values encoded with `prost` round-trip to the expected field map; random binary does not detect.

### P1.6 float32 / float64 vector view (manual)
- Little-endian; the length must be divisible by 4 or 8; reject non-finite values. Show the dimension count, a numeric list (virtualized if long), and min / max / L2 norm. Reuse the f16/bf16 helpers in `crates/zedis-core/src/search_params.rs:136` if adding f16/bf16 is cheap.
- Manual only (P1.1). When a RediSearch index schema says a HASH field is `VECTOR` with a known type, preselect this view for that field (optional, only if the schema is already loaded in that view).

### P1.7 Custom decoder on collection elements (desktop)
- Today script viewers apply to String keys only (`string.rs:686`; `element.rs:121` skips them). #300 asked for this. Run the matched script viewer for Hash / List / Set / ZSet elements in the element detail panel only, **not** for every table cell, because spawning a process per cell is too costly. Same timeout and env-var safety as `ScriptManager`. Desktop only (the wasm stub stays a no-op). Update `docs/CUSTOM_DECODER.md` / `_zh.md`.

### P1.8 Smaller decoder items (one change, after P1.1–P1.5)
- xerial snappy-java framing (magic `82 53 4E 41 50 50 59 00`), auto.
- Raw Snappy block, manual (`snap::raw`, already a dependency).
- Pickle protocols 0/1, manual.
- MessagePack scalar values, manual.
- Hessian2 (Dubbo): pure-Rust decoder implemented in `crates/zedis-core/src/codec/hessian2.rs` (0 new deps), wired into `DataFormat::Hessian2` / `DecodeFormat::Hessian2`, auto-detected strictly on leading `'C'` dotted Java class-defs or non-UTF-8 structured containers (`len > 8`, 100% consumed).
  - **Hessian2 spike findings (2026-12-13):**
    - *Wire tags:* Hessian 2.0 (`hessian-lite` in Apache Dubbo) uses single-byte opcodes: `N` (`0x4e`), `T`/`F` (`0x54`/`0x46`), ints (`0x49`, compact `0x80..=0xd7`), longs (`0x4c`, compact `0xd8..=0xff`), doubles (`0x44`, `0x67..=0x6b`), dates (`0x4a` 8B ms / `0x4b` 4B min), UTF-8 strings (`0x00..=0x1f`, `0x30..=0x33`, non-final `R` `0x52`, final `S` `0x53`), binary (`0x20..=0x2f`, `0x34..=0x37`, `A` `0x41`, `B` `0x42`), class defs `C` (`0x43`) `type_name field_count fields*`, instances `O` (`0x4f`) / `0x60..=0x6f`, typed/untyped maps `M`/`H` (`0x4d`/`0x48` … `Z` `0x5a`), typed/untyped lists (`0x55..=0x58`, `0x70..=0x7f`), and back-references `Q` (`0x51`).
    - *Detection heuristics:* Cached Redis values lack RPC packet headers (`H 0x02 0x00`), and short ASCII tokens (`N`, `T`, `F`, `H...Z`, `0x03abc`) collide with valid Hessian2 scalars. Safe auto-detect must require non-UTF-8 or leading `'C'` (`0x43`) with a dotted Java class name plus full 100%-consumed parse (`len > 8`), never auto-detecting bare scalars.
    - *Edge cases:* String chunk lengths (`0x52`/`0x53`/`0x00..=0x1f`/`0x30..=0x33`) count Java UTF-16 code units rather than UTF-8 bytes (critical for surrogate pairs/CJK); `Q` references share index slots across maps/lists/objects and need cycle guards; `hessian-lite` adds Dubbo class/exception/`BigDecimal` serializer conventions and non-string map keys.
    - *Recommendation:* Feasible in ~400 lines of pure Rust (`crates/zedis-core/src/codec/hessian2.rs`, 0 new deps), exposed in `View as -> Hessian2` for all values and auto-detected only on `'C'` (`0x43`) dotted Java class-def or strict non-UTF-8 container streams.

### Explicitly out of scope
- Writing decoded values back (ADR 8).
- Faithful Kryo / FST decoding: impossible without the class registry. Zedis already shows readable strings inside such blobs (v0.19). Instead, add one ready-made script-decoder example for Redisson/Kryo to `docs/CUSTOM_DECODER*.md`, if a CLI tool for it can be verified.

---

## P2 — Make existing power visible

### P2.1 Tools discoverability
- **Current code:** all 16 non-editor panels (`src/states/server/route.rs:50-74`) are reached only through ⌘K or a ghost hamburger icon (tooltip "Server tools") in the status bar (`src/views/status_bar/server_status.rs:377-388`, `src/views/status_bar/tools_menu.rs:59-457`, about 22 entries on stock Redis 7). The sidebar lists only connections. The welcome copy says "every tool lives" in ⌘K; the Tools menu is never mentioned.
- **Change:**
  - Under the **active** connection in the sidebar (`src/views/sidebar.rs`), render a short nested list of the most-used destinations, each with an icon and a label: Keys (Editor), Terminal, Metrics, Slow log, Memory analysis, Clients. Then add "All tools…", which opens the existing Tools menu anchored there.
  - Respect `required_commands` and capability hiding exactly as `tools_menu.rs` does; build the list from the same source of truth and do not duplicate the rules.
  - In the collapsed 52 px rail, show icons only, with tooltips.
  - Selected state uses `list_active`, never a border stripe.
  - Keep the status bar menu.
- **Design check before coding:** build it, then screenshot it in light and dark at 960×600 and at UI font 18. If the sidebar becomes too crowded at the default 180 px width, stop and report back with the screenshots rather than shrinking text.

### P2.2 "What's new" after an update (desktop)
- There are no release notes inside the app after updating (`change_log_dialog.rs` is a per-key change log, not release notes). On the first launch after the version changes (store the last-seen version in the existing app config), show **one** non-modal notification: "Updated to vX.Y — see what's new". It opens the bundled `CHANGELOG.md` section for that version in a `Sheet` or dialog.
- Do not show it on a first install. Do not show it when P0.2's onboarding is visible.

### P2.3 Hard-coded English strings found in the audit
- `DB:` (`status_bar.rs:687`), `Auto` / `Plain` / `Hex` (`bytes_editor/bars.rs:60`) and "Server name is required" (`states/app/servers.rs:~377`, removed by P0.4). Grep `src/views` for other hard-coded `"…"` labels near these and localize the ones you touch.

### P2.4 Fix stale agent docs
- `docs/agents/view-catalog.md` says the Soft wrap / format / Auto|Plain|Hex controls are in the status bar and cites `status_bar/editor_controls.rs`, which no longer exists (lines ~150, ~170, ~296). It lists `servers.rs` at 1,745 lines (now ~1,343). It flags a key-tree dark-mode hover issue that is already fixed (`delegate.rs:203-221`). It puts Default DB on General, and says unsupported Tools entries are greyed out (they are hidden). Correct all of these.

---

## P3 — Trust and distribution blockers

### P3.1 Windows code signing (#15)
- **Status 2026-12-13:** SignPath is reviewing. The `release-signing` policy shows `INVALID` with `Release certificate 2026 … CSR PENDING`, which means the certificate is being issued. `SIGNPATH_RELEASE_SIGNING` must stay unset until the policy is valid (see project memory `signpath-onboarding-status.md`).
- **Prepare the workflow before switching on:** production signing requests need **manual approval in the SignPath UI**. `.github/workflows/publish.yml:533-542` submits with `wait-for-completion: true` and a 1800 s timeout inside the Windows build job, so an approval slower than 30 minutes fails the release.
  - Split it: the build job uploads the unsigned artifact. A separate `sign-windows` job submits the request and waits with a long timeout (for example 6 h, within the GitHub job limit). Downstream jobs depend on `sign-windows`.
  - Keep the existing behavior when signing is off.
  - **Do not trigger any workflow run.** Editing the file is fine; dispatching it needs the user's explicit approval.
- After the first signed release, reply on #15, close it, and check the winget manifest (README mentions winget).

### P3.2 Windows CJK font fallback (#45)
- No CJK fallback is configured anywhere (grep finds no YaHei, PingFang, Noto or `font_fallbacks`). The UI font is `.SystemUIFont` (Segoe UI on Windows); mono is bundled JetBrains Mono (`src/helpers/font.rs:21-28`). GPUI supports fallbacks (`gpui-pre 0.3.15`: `text_system/font_fallbacks.rs`, `Styled` / `TextStyle` `font_fallbacks`).
- **Change:** on Windows, set UI and mono fallbacks to `Microsoft YaHei UI`, `Microsoft YaHei`, `Yu Gothic UI`, `Malgun Gothic`. On Linux use `Noto Sans CJK SC` / `Noto Sans CJK JP` / `WenQuanYi Micro Hei`. macOS needs nothing. Gate with `#[cfg(target_os = "windows")]` at item level in `font.rs`.
- **Verification limit:** this cannot be checked visually on the Mac. Say so in the report and ask the #45 reporter to test the nightly; do not trigger the nightly yourself.

### P3.3 Linux packaging (#9, #155)
- Add the FlatPark install command from #155 to the Linux section of `README.md` / `README_zh.md`, labelled "community-maintained". Whether to submit to Flathub is the maintainer's call: do not submit. Leave #9 open with a comment only if the maintainer asks.

### P3.4 Issue tracker noise (optional, maintainer decision)
- Most recent issues are RUSTSEC advisories opened by the audit bot, so a visitor's first impression is a list of security bugs. Options to present to the maintainer, not to apply on your own: label them `security-advisory` and filter them out of the default view, or let the daily `rustsec/audit-check` fail the workflow without opening issues.

---

## P4 — Positioning

### P4.1 README first screen
- The README opens with five dense bullets about every capability. Rewrite the top of `README.md` / `README_zh.md` (keep both in sync) to three promises:
  1. Opens your million-key database without lag.
  2. Reads your data: two-layer auto decode, Java / PHP / pickle / MessagePack / Protobuf / images.
  3. Safe on production: Prod write lock, typed confirms, no telemetry.
- Then add one line: "Coming from Another Redis Desktop Manager, Tiny RDM or Redis Insight? Paste the export file to bring every connection over."
- Move the observability, web, MCP and Valkey details below the fold or into `docs/FEATURES*.md`. Keep the screenshots table.

### P4.2 Honest comparison page
- Add `docs/COMPARISON.md` / `docs/COMPARISON_zh.md`, linked from the README. It is a factual table: Zedis vs ARDM vs Tiny RDM vs Redis Insight covering connection types, decoders (use the P1 table, updated as P1 items land), observability, safety, web build and license.
- Every competitor cell must cite the competitor's README or source file as of the date written. Mark anything unverified as unverified. No marketing adjectives.

### P4.3 Release narrative (owner: maintainer; agents only draft)
- For each release that ships a P0 or P1 item, draft a short "what changed for you" note in `CHANGELOG.md` style, which the maintainer may post (V2EX, Juejin, r/rust, r/redis, Show HN). Agents never post anywhere.

---

## P5 — Feedback loop without telemetry

- Zedis has no telemetry and must keep it that way. Use these instead:
  - Add an optional "Which Redis client did you use before?" field to the bug and feature issue templates (`.github/ISSUE_TEMPLATE/`).
  - Add `scripts/release-stats.sh`, a read-only `gh api` script that prints downloads per release and per asset (desktop vs fast vs platform), so the maintainer can see whether polish releases move downloads.
- After P0 ships, re-read new issues for any first-run complaint and add it here.

---

## Progress tracker

| Step | Area | Summary | Status |
|---|---|---|---|
| P0.1 | First run | DB switcher in key-tree header + palette; "Other database…" when the count is unknown | Done |
| P0.2 | First run | Remove welcome modal; one onboarding surface; responsive guide card | Done |
| P0.3 | First run | Empty-state copy names ARDM / Tiny RDM / Redis Insight / URI; Upload icon | Done |
| P0.4 | First run | Optional name, save-and-open, quick-connect input | Done |
| P0.5 | First run | Default database on the General tab | Done |
| P0.6 | First run | ⌘↩ / Ctrl+↩ confirm in danger dialogs | Done |
| P1.1 | Decoders | Manual "View as" picker + persisted key-pattern bindings (v2) | Done |
| P1.2 | Decoders | zlib auto + raw deflate manual | Done |
| P1.3 | Decoders | LZ4 frame | Done |
| P1.4 | Decoders | Brotli (manual) | Done |
| P1.5 | Decoders | Protobuf raw wire decode | Done |
| P1.6 | Decoders | float32/64 vector view | Done |
| P1.7 | Decoders | Custom decoder on collection elements | Done |
| P1.8 | Decoders | xerial / raw Snappy, pickle 0/1, msgpack scalars, pure-Rust Hessian2 decoder | Done |
| P2.1 | Discoverability | Panel shortcuts under the active connection in the sidebar | Done |
| P2.2 | Discoverability | "What's new" after update | Done |
| P2.3 | Discoverability | Localize hard-coded labels | Done |
| P2.4 | Docs | Fix stale `view-catalog.md` | Done |
| P3.1 | Trust | Split SignPath signing job for manual approval; close #15 after first signed release | Workflow split done; cert pending |
| P3.2 | Trust | Windows/Linux CJK font fallback (#45) | Implemented — awaits native Windows/Linux visual confirmation |
| P3.3 | Distribution | FlatPark in README | Done |
| P3.4 | Repo | Report-only scheduled `cargo audit` without auto-opening public issues | Done |
| P4.1 | Positioning | README first screen: three promises + migration line | Done |
| P4.2 | Positioning | `docs/COMPARISON*.md` with citations | Done |
| P4.3 | Positioning | Release narrative drafts | Drafted (owner: maintainer) |
| P5 | Feedback | Issue-template field + `scripts/release-stats.sh` | Done |

Suggested batches: **Batch 1** = P0.1–P0.6 + P2.3. **Batch 2** = P1.1–P1.4. **Batch 3** = P1.5–P1.7 + P2.1. **Batch 4** = P2.2, P2.4, P3.2, P3.3, P4.1, P4.2, P5. P3.1 runs whenever SignPath releases the certificate.

---

## P4.3 — v0.20 Release Narrative Draft (Owner: Maintainer)

### English

**Zedis v0.20 — What changed for you**

- **Database switching where you expect it:** Added a compact DB selector to the top of the key tree (alongside the status bar selector and `⌘K` palette entries). When `CONFIG GET databases` is blocked on an empty instance, **Other database…** lets you jump directly to any DB index.
- **Faster first connection:** Removed the startup welcome modal and duplicate toasts. Fresh installs now show a single empty-state screen with a one-line quick-connect input (`host:port` or `redis://…`), optional connection names, **Default database** moved onto the General tab, and saving a new connection opens it immediately.
- **Confirm destructive actions without the mouse:** Danger dialogs keep initial focus on Cancel to prevent accidental Enter confirms, and now accept `⌘↩` / `Ctrl+↩` (with a shortcut hint on the danger button).
- **Manual "View as" picker & expanded decoders:** Added a session-scoped **View as** picker across String keys and Hash/List/Set/ZSet elements covering 29 formats: automatic `zlib` and `LZ4` frame peeling, xerial Snappy framing, schema-less raw Protobuf wire decoding, manual Brotli / raw deflate / raw Snappy / Pickle 0–1 / MessagePack scalars, and `float32`/`float64`/`float16`/`bfloat16` vector inspection with min/max/L2 stats. Desktop builds also run configured custom script viewers inside the collection element detail panel.
- **Easier panel discovery & CJK fallbacks:** Added quick panel shortcuts under the active connection in the sidebar, an in-app post-update **What's new** notice/changelog viewer on desktop, localized previously hard-coded controls (`DB:`, `Auto`/`Plain`/`Hex`), and platform CJK font fallbacks for Windows and Linux.
- **Docs & comparison:** Updated READMEs (including community-maintained Flatpak install notes) and added a cited comparison table in `docs/COMPARISON.md`.

### 中文

**Zedis v0.20 — 面向使用者的更新要点**

- **更顺手的数据库切换：** 在键树顶部新增数据库选择器（与状态栏和 `⌘K` 命令面板同步）；当空实例禁用 `CONFIG GET databases` 时，可通过 **其他数据库…** 直接输入索引切换。
- **开箱即连接：** 移除遮挡界面的欢迎弹窗与重复提示，合并为单一引导页并新增单行快速连接（支持 `host:port` 或 `redis://…`）；连接名称改为可选、**默认数据库**移至常规设置页，新建连接保存后立即打开。
- **危险操作键盘确认：** 危险确认框保持默认聚焦“取消”以防误触回车，同时支持 `⌘↩` / `Ctrl+↩` 快捷确认并在危险按钮上标注快捷键提示。
- **手动“查看方式”与更多解码器：** 为 String 键值及 Hash/List/Set/ZSet 元素详情新增会话级 **查看方式** 选择器（29 种格式），新增 `zlib` 与 `LZ4` 帧自动解包、xerial Snappy 帧、无 schema Protobuf 原始线框解析，以及手动 Brotli / 原始 Deflate / 原始 Snappy / Pickle 0–1 / MessagePack 标量与 `float32`/`float64`/`float16`/`bfloat16` 向量统计视图；桌面端支持在集合元素详情面板运行自定义解码脚本。
- **常用面板直达与字体回退：** 在侧边栏当前连接下展示常用面板入口，桌面端更新后首次启动提供 **更新内容** 通知与版本日志弹窗，补齐 `DB:`、`Auto`/`Plain`/`Hex` 本地化，并为 Windows / Linux 补充 CJK 回退字体配置。
- **文档与对比：** 更新 README（附社区维护的 Flatpak 安装方式）并新增带源码引用依据的 `docs/COMPARISON.md` / `docs/COMPARISON_zh.md`。
