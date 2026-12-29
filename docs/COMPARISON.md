[中文](./COMPARISON_zh.md) | English · [← Back to README](../README.md)

# Client Comparison: Zedis vs ARDM vs Tiny RDM vs Redis Insight

> **Verification baseline:** All competitor claims on this page were checked against each project's public GitHub source files on **2026-12-13**. Anything not verified directly in inspected files is marked `unverified`. Decoders and formats listed for Zedis include P0/P1/P2 capabilities on the current development line.

## Inspected Source References (as of 2026-12-13)

| Client | Repository | Primary Inspected Files |
| --- | --- | --- |
| **Zedis** | `vicanso/zedis` | `Cargo.toml`, `crates/zedis-core/src/codec/`, `src/views/bytes_editor/`, `src/views/danger_confirm.rs`, `src/states/server/string.rs`, `zedis-bridge/`, `LICENSE` |
| **Another Redis Desktop Manager (ARDM)** | `qishibo/AnotherRedisDesktopManager` | `package.json`, `LICENSE`, `README.md`, `src/components/FormatViewer.vue`, `src/components/viewers/`, `src/util.js`, `src/protobufRaw.js`, `src/redisClient.js`, `src/storage.js`, `src/components/NewConnectionDialog.vue`, `src/components/contents/KeyContent*.vue`, `src/components/{Status,SlowLog,MemoryAnalysis,CliTab,CommandLog}.vue` |
| **Tiny RDM** | `tiny-craft/tiny-rdm` | `go.mod`, `LICENSE`, `README.md`, `main_web.go`, `backend/types/view_type.go`, `backend/utils/convert/convert.go`, `backend/utils/convert/*.go`, `backend/types/connection.go`, `backend/services/*.go`, `backend/storage/connections.go`, `backend/api/router.go`, `backend/api/auth.go` |
| **Redis Insight** | `RedisInsight/RedisInsight` | `package.json`, `LICENSE`, `Dockerfile`, `redisinsight/ui/src/constants/keys.ts`, `redisinsight/ui/src/utils/decompressors/decompressors.ts`, `redisinsight/ui/src/utils/formatters/valueFormatters.tsx`, `redisinsight/ui/src/pages/home/components/manual-connection/manual-connection-form/forms/DecompressionAndFormatters.tsx`, `redisinsight/ui/src/components/production-write-confirmation/ProductionWriteConfirmationProvider.tsx`, `redisinsight/api/src/modules/` |

---

## 1. Architecture & Platform Support

| Dimension | Zedis | Another Redis Desktop Manager | Tiny RDM | Redis Insight |
| --- | --- | --- | --- | --- |
| **Core stack** | Rust + GPUI (GPU-rendered; optional GPUI Fast backend) | Electron + Vue 2 + Element UI + `ioredis` | Wails v2 (Go backend + system WebView + Vue 3 / Naive UI) + `go-redis/v9` | Electron + NestJS (Node.js) + React / Vite |
| **Desktop OS** | macOS, Windows, Linux | macOS, Windows, Linux | macOS, Windows, Linux | macOS, Windows, Linux |
| **Browser / Docker build** | WebAssembly (`zedis-web`) + Rust `axum` (`zedis-bridge`) | Desktop only | Gin HTTP server (`main_web.go`, `docker-compose.yml`) | Web server + Docker (`Dockerfile`) |
| **Local storage** | Embedded `redb` (`crates/zedis-db`) | `localStorage` (`src/storage.js`) | Local files (`connections.yaml` / `preferences`) | SQLite / TypeORM (`database.entity.ts`) |

---

## 2. Connections & Topology

| Capability | Zedis | ARDM | Tiny RDM | Redis Insight |
| --- | --- | --- | --- | --- |
| **Standalone / Sentinel / Cluster** | Yes (Sentinel multi-seed + separate sentinel auth; Cluster replica reads + Valkey 9 multi-db) | Yes (`NewConnectionDialog.vue`) | Yes (`backend/types/connection.go`, separate sentinel auth) | Yes (`database.entity.ts`, separate sentinel auth) |
| **TLS / mTLS & SNI override** | Yes (CA, client cert/key, PKCS#8 passphrase, SNI) | TLS/SSL (`NewConnectionDialog.vue`); SNI override `unverified` | Yes (`ConnectionSSL`: CA, cert/key, SNI, insecure) | Yes (`caCert`, `clientCert`, `tlsServername`) |
| **SSH tunnel** | Password, key + passphrase, SSH agent, `~/.ssh/config`, multi-hop `ProxyJump` chains (up to 4 hops) | Password, key + passphrase, SSH agent (`NewConnectionDialog.vue`) | Password, key + passphrase, SSH agent (`ConnectionSSH`) | Password, private key (`ssh-options.entity.ts`); agent `unverified` |
| **Unix socket & app proxy** | Unix socket (`host` field); HTTP / SOCKS5 proxy for app outbound requests | `unverified` | Unix socket (`Sock`), HTTP / SOCKS5 proxy (`ConnectionProxy`) | `unverified` |
| **Staged link diagnostics** | `DNS → TCP → SSH → TLS → AUTH → PING` waterfall | Test connection only (`README.md`) | Test connection (`connection_service.go`) | Connection test |
| **Server capability probing** | Probes commands at connect (`ServerFeatures`), hides unsupported Tools entries and disables ACL-denied actions with reason | `unverified` | `unverified` | `HostingProvider` detection (`database.entity.ts`) |
| **Connection import** | URI (`redis://`, `valkey://`), Zedis JSON / `ZEDIS1.…` encrypted token, ARDM `.ano`, Tiny RDM `connections.yaml`, Redis Insight, AWS ElastiCache / GCP Memorystore / Azure Cache CLI JSON | `connections.ano` | Connection export/import (`connections.yaml` / zip) | Database import (`database-import/`) |

---

## 3. Value Decoders & Formatters

In source inspection as of 2026-12-13 (`A` = auto-detected, `M` = manual selection, `DB` = per-database setting):

| Decoder / Capability | Zedis | ARDM (`FormatViewer.vue`, `viewers/`) | Tiny RDM (`view_type.go`, `convert.go`) | Redis Insight (`keys.ts`, `decompressors.ts`, `valueFormatters.tsx`) |
| --- | --- | --- | --- | --- |
| **Manual "View as" picker** | Yes — session-scoped + persisted per-server key-pattern rules (`Exact`/`Prefix`/`Suffix`/`Regex`) next to `Auto \| Plain \| Hex` (`view_as.rs`, `view_as_rules.rs`, `codec/mod.rs`) | Yes (`selectedView` dropdown in `FormatViewer.vue`) | Yes (separate Decode + Format selectors) | Yes (`KeyValueFormat` selector; formatters are manual, per-DB compression in `DecompressionAndFormatters.tsx`) |
| **Nested wrapper peeling** | Automatic up to 2 layers (`Base64` ⇄ `gzip` / `zlib` / `zstd` / `LZ4` / `Snappy`) before inner decode | Single-step viewer selection | 2-step pipeline (`decodeWith` → `autoViewAs` text formatter) | Per-database compressor (`DecompressionAndFormatters.tsx`) + manual formatter |
| **zlib (`78 xx`)** | **A + M** (`flate2::ZlibDecoder`, size-capped) | **A + M** (`ViewerDeflate.vue`, `util.js`) | **M** (`deflate_convert.go` uses raw flate; zlib header `unverified`) | **DB** (`PHPGZCompress` via `pako.inflate`) |
| **Raw deflate** | **M** (`flate2::DeflateDecoder`) | **A + M** (`ViewerDeflateRaw.vue`, `util.js`) | **M** (`deflate_convert.go`; auto-detect commented out) | No (`KeyValueCompressor` lists `PHPGZCompress` only) |
| **Brotli** | **M** (`brotli-decompressor`, size-capped) | **A + M** (`ViewerBrotli.vue`, trial decode in `util.js`) | **M** (`brotli_convert.go`; auto-detect commented out) | **DB** (`brotli-dec-wasm`) |
| **LZ4 frame (`04 22 4D 18`)** | **A + M** (`lz4_flex::frame`, plus size-prepended LZ4 block) | No | **A + M** (`lz4_convert.go`, `pierrec/lz4/v4`) | **DB** (`LZ4` magic `4,34,77,24` via `lz4js`) |
| **gzip / zstd / Snappy** | **A + M** gzip, zstd, Snappy framed, xerial Snappy (`82 53 4E 41 50 50 59 00`); **M** raw Snappy | **A + M** gzip; zstd / Snappy absent | **A + M** gzip, zstd; Snappy absent | **DB** gzip, zstd, Snappy (`decompressors.ts`) |
| **Protobuf (schema & raw wire)** | `.proto` schemas (exact/prefix/suffix/regex) + strict **A / M** `protobuf (raw)` (auto only when non-UTF-8, len > 10, 100% consumed) | `.proto` via `protobufjs` + **A / M** `Rawproto` (`src/protobufRaw.js`, len > 10) | No built-in Protobuf decoder (custom script only) | **M** `Protobuf` (`rawproto` in `valueFormatters.tsx`); `.proto` registry `unverified` |
| **float32 / float64 / float16 / bfloat16 vector view** | **M** `float32 LE` / `float64 LE` / `float16 LE` / `bfloat16 LE` (dimension count, min/max/L2 norm, numeric list) | Separate `Vector` key type (`KeyContentVector.vue`); per-string float array absent | No | **M** `Vector 32-bit` / `Vector 64-bit` (`valueFormatters.tsx`) |
| **JSON / XML / YAML** | **A + M** JSON (+ JSONPath + interactive JSON tree), XML, YAML | **A + M** JSON; XML / YAML absent | **A + M** JSON / Unicode JSON / YAML / XML | **M** JSON (+ JSON viewer) / Markdown; XML / YAML absent |
| **Java / Hessian2 / PHP / Pickle / MessagePack** | **A + M** Java (`AC ED 00 05`), Hessian2 (Dubbo `'C'` class-def / non-UTF-8 container auto, full manual), PHP `serialize()`, Pickle (2–5 auto, 0–1 manual), MessagePack (incl. scalars manual) | **A + M** Java, PHP, Pickle, MessagePack | **A + M** PHP, Pickle, MessagePack; Java absent | **M** Java, PHP, Pickle, MessagePack (incl. LZ4 helper) |
| **CBOR / BSON / JWT / Timestamps / Images** | **A + M** CBOR (RFC 8949), BSON, JWT, URL/form, Base64, Unix timestamps, PNG/JPG/WEBP/SVG/GIF | Binary / Hex / Text (`viewers/`); CBOR / BSON / JWT absent | Base64, Hex, Binary, BitSet (`view_type.go`); CBOR / BSON / JWT absent | DateTime, HEX, Binary (`keys.ts`); CBOR / BSON / JWT absent |
| **Custom decoder on collection elements** | Desktop external script viewers on String keys & Hash/List/Set/ZSet detail panel (not per table cell), with bidirectional `encode_command` write-back on both | `FormatViewer` (`ViewerCustom.vue`) inside Hash/List/Set/ZSet/Stream edit dialogs | `CmdConvert` invoked in `GetHashValue` and collection detail views (`browser_service.go`) | UI visualization plugins (`PluginService`), not external shell decoders per element |
| **Decoded write-back** | Editable on String keys and Hash/List/Set/ZSet elements (with a **Raw** toggle; Hash fields & ZSet scores stay raw) for auto-detected exact-inverse `<= 2`-layer wrappers (`gzip`, `zlib`, `zstd`, `Snappy` framed, `LZ4` frame/block, `Base64`) around UTF-8 text (`Text`/`JSON`/`XML`/`YAML`), plus desktop `encode_command`; serialization formats, Brotli, xerial/raw Snappy, raw deflate, truncated previews, and manual `"View as"` overrides stay read-only (ADR 8) | Editable inside `FormatViewer` / `ViewerCustom` | Bidirectional `SaveAs` (`convert.go`) | Editable for JSON/Unicode/ASCII/Msgpack/PHP/Markdown/DateTime; read-only for Protobuf/Java/Pickle/Vector/Hex (`valueFormatters.tsx`) |

---

## 4. Observability & Administration

| Feature | Zedis | ARDM | Tiny RDM | Redis Insight |
| --- | --- | --- | --- | --- |
| **Live metrics & history** | GPU charts + 7-day local persistence + 8 threshold alert rules + Command Stats + Raw INFO diff | `Status.vue` live INFO cards (no 7-day persisted charts) | `ServerInfo` snapshot (`browser_service.go`) | `cluster-monitor/` & overview metrics |
| **Memory analysis** | Online `SCAN` + **offline `.rdb` parser** + Data Dictionary + rule engine + optional OpenAI-compatible tips | `MemoryAnalysis.vue` (online scan) | Absent in `backend/services/` | `database-analysis/` (online `KeysScanner`; offline RDB absent) |
| **Slow Log & Latency** | Slow Log ↔ Latency correlation + Valkey `COMMANDLOG` + `MEMORY`/`LATENCY DOCTOR` + `SCRIPT SHOW` | `SlowLog.vue` | `GetSlowLogs` (`browser_service.go`) | `slow-log/` module |
| **`MONITOR` & Client list** | Multi-master `MONITOR` (self-filter, bounded sampling, read-only replay) + `CLIENT LIST` (`All`/`By IP`/`By User`, buffer alerts, `CLIENT PAUSE`/`KILL`) | `monitor` mode inside `CliTab.vue`; client list `unverified` | `monitor_service.go`, `GetClientList` (`browser_service.go`) | `profiler/` (`MONITOR`) |
| **Hot Keys & Value Search** | `HOTKEYS` (Redis 8.6+) + guarded Value Search | Absent in `src/components/` | Absent in `backend/services/` | `unverified` |
| **Cluster / Sentinel / ACL / Persistence** | Cluster tree + slot map + load + resharding (incl. atomic Valkey 9 / Redis 8.4), Sentinel admin, Replication, full ACL editor + `ACL DRYRUN`/`LOG`, RDB/AOF panel, Keyspace events, Troubleshooting Report | Cluster/Sentinel connections; ACL/Persistence/Resharding UI absent | Cluster/Sentinel connections; ACL/Persistence/Resharding UI absent | `redis-sentinel/`, `cluster-monitor/`; dedicated ACL editor absent from `modules/` |
| **Modules** | RediSearch (`FT.*`), Functions (`FCALL`), Streams + PEL + IDMP, Vector Set KNN, Geo Map, TimeSeries + `TS.MRANGE`, Bloom/Cuckoo/CMS/Top-K/t-digest | Streams, ReJSON, TimeSeries, Vector, Array (`src/components/contents/`) | Streams (`AddStreamValue`, `RemoveStreamValues`) | RediSearch, ReJSON, TimeSeries, Streams, Vector Set, Graph (`keys.ts`, `browser/`) |
| **Valkey support** | Dual Redis / Valkey version floors (`floors.rs`), `COMMANDLOG`, atomic slot migration, cluster multi-db | Connects (`ioredis`); Valkey-specific panels absent | Connects (`go-redis`); Valkey-specific panels absent | `HostingProvider.VALKEY` (`database.entity.ts`) |

---

## 5. Production Safety & Privacy

| Control | Zedis | ARDM | Tiny RDM | Redis Insight |
| --- | --- | --- | --- | --- |
| **Environment tags & Prod write lock** | Dev / UAT / Prod tags; Prod starts write-locked (15-min unlock window, also enforced by bridge) | No Prod write lock window | No Prod write lock window | `Environment.Production` tag (`database.entity.ts`) |
| **Typed confirmation on Prod** | `TypedConfirm` requires server name on Prod; `⌘↩ / Ctrl+↩` on `.danger()` dialogs (`danger_confirm.rs`) | Standard confirm dialogs | Standard confirm dialogs (`DeleteKeyDialog.vue`, `FlushDbDialog.vue`) | `TypeToConfirmModal` for `Environment.Production` (can skip per session per command, `ProductionWriteConfirmationProvider.tsx`) |
| **Read-only mode** | Per-connection setting, session toggle, and RBAC `ReadOnly` role | `connectionReadOnly` switch (`src/redisClient.js`) | Not present in `ConnectionConfig` | `unverified` |
| **Secret storage** | Encrypted per-machine (`master.key` in macOS Keychain / Windows Credential Manager / Linux `0600` file, or bridge `master.key`) | Plaintext JSON in `localStorage` (`src/storage.js`) | Plaintext YAML in `connections.yaml` (`backend/storage/connections.go`) | `EncryptionService` (`keytar` / key / plain in `encryption.service.ts`) |
| **CAS write guard & recycle bin** | `SET … IFEQ` CAS check (Redis 8.4+ / Valkey 8.1+); 24h local recycle bin | No | No | `unverified` |
| **Telemetry** | Zero telemetry (only opt-out update check + user-configured AI endpoint) | `unverified` | Desktop sends Google Analytics (`backend/services/ga_service.go`; disabled in `main_web.go`) | Telemetry module (`redisinsight/api/src/modules/analytics/telemetry.base.service.ts`) |

---

## 6. Web Deployment, RBAC & MCP

| Capability | Zedis (`zedis-bridge`) | ARDM | Tiny RDM (`main_web.go`) | Redis Insight (`Dockerfile`) |
| --- | --- | --- | --- | --- |
| **Self-hosted Web UI** | Yes (`vicanso/zedis-web`, wasm + Rust bridge) | No | Yes (`ghcr.io/tiny-craft/tiny-rdm`, Gin + WebSocket) | Yes (Docker image, NestJS + React) |
| **Multi-user accounts & RBAC** | Yes (`Admin` / `Full` / `ReadOnly` roles, per-server `:ro` & visibility rules, invites, approval signup, proxy SSO, locked demo accounts) | N/A | Single admin credentials (`ADMIN_USERNAME` / `ADMIN_PASSWORD` in `backend/api/auth.go`) | No multi-user RBAC module in `redisinsight/api/src/modules/` |
| **Audit log & webhooks** | JSON audit log (`--audit-log`, `--audit-writes`) + Feishu / DingTalk / WeCom / Slack webhooks | N/A | No | No |
| **Built-in MCP server** | Yes — read-only `POST /v1/mcp` with scoped tokens & 10 Redis tools | No | No | No (root `mcp.json` configures dev IDE MCP tools only) |

---

## 7. License

| Client | License |
| --- | --- |
| **Zedis** | `Apache-2.0` (`LICENSE`) |
| **Another Redis Desktop Manager** | `MIT` (`LICENSE`) |
| **Tiny RDM** | `GPL-3.0` (`LICENSE`) |
| **Redis Insight** | `SSPL` — Server Side Public License v1 (`LICENSE`, `package.json`) |
