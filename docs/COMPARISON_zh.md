中文 | [English](./COMPARISON.md) · [← 返回 README](../README_zh.md)

# 客户端对比：Zedis vs ARDM vs Tiny RDM vs Redis Insight

> **核验基线：** 本页所有竞品条目均于 **2026-12-13** 对照各项目公开 GitHub 源码核实。未在已检查文件中直接验证的单元格均标注为 `unverified`。Zedis 列包含当前开发线上的 P0/P1/P2 能力。

## 已核验的源码参考（截至 2026-12-13）

| 客户端 | 仓库 | 主要核验文件 |
| --- | --- | --- |
| **Zedis** | `vicanso/zedis` | `Cargo.toml`、`crates/zedis-core/src/codec/`、`src/views/bytes_editor/`、`src/views/danger_confirm.rs`、`src/states/server/string.rs`、`zedis-bridge/`、`LICENSE` |
| **Another Redis Desktop Manager (ARDM)** | `qishibo/AnotherRedisDesktopManager` | `package.json`、`LICENSE`、`README.md`、`src/components/FormatViewer.vue`、`src/components/viewers/`、`src/util.js`、`src/protobufRaw.js`、`src/redisClient.js`、`src/storage.js`、`src/components/NewConnectionDialog.vue`、`src/components/contents/KeyContent*.vue`、`src/components/{Status,SlowLog,MemoryAnalysis,CliTab,CommandLog}.vue` |
| **Tiny RDM** | `tiny-craft/tiny-rdm` | `go.mod`、`LICENSE`、`README.md`、`main_web.go`、`backend/types/view_type.go`、`backend/utils/convert/convert.go`、`backend/utils/convert/*.go`、`backend/types/connection.go`、`backend/services/*.go`、`backend/storage/connections.go`、`backend/api/router.go`、`backend/api/auth.go` |
| **Redis Insight** | `RedisInsight/RedisInsight` | `package.json`、`LICENSE`、`Dockerfile`、`redisinsight/ui/src/constants/keys.ts`、`redisinsight/ui/src/utils/decompressors/decompressors.ts`、`redisinsight/ui/src/utils/formatters/valueFormatters.tsx`、`redisinsight/ui/src/pages/home/components/manual-connection/manual-connection-form/forms/DecompressionAndFormatters.tsx`、`redisinsight/ui/src/components/production-write-confirmation/ProductionWriteConfirmationProvider.tsx`、`redisinsight/api/src/modules/` |

---

## 1. 架构与平台支持

| 维度 | Zedis | Another Redis Desktop Manager | Tiny RDM | Redis Insight |
| --- | --- | --- | --- | --- |
| **核心技术栈** | Rust + GPUI（GPU 渲染；可选 GPUI Fast 后端） | Electron + Vue 2 + Element UI + `ioredis` | Wails v2（Go 后端 + 系统 WebView + Vue 3 / Naive UI）+ `go-redis/v9` | Electron + NestJS（Node.js）+ React / Vite |
| **桌面端系统** | macOS、Windows、Linux | macOS、Windows、Linux | macOS、Windows、Linux | macOS、Windows、Linux |
| **浏览器 / Docker 部署** | WebAssembly（`zedis-web`）+ Rust `axum`（`zedis-bridge`） | 仅桌面端 | Gin HTTP 服务（`main_web.go`、`docker-compose.yml`） | Web 服务 + Docker（`Dockerfile`） |
| **本地存储** | 内嵌 `redb`（`crates/zedis-db`） | `localStorage`（`src/storage.js`） | 本地文件（`connections.yaml` / `preferences`） | SQLite / TypeORM（`database.entity.ts`） |

---

## 2. 连接与拓扑

| 能力 | Zedis | ARDM | Tiny RDM | Redis Insight |
| --- | --- | --- | --- | --- |
| **单机 / Sentinel / Cluster** | 支持（Sentinel 多种子地址 + 独立哨兵认证；Cluster 副本读 + Valkey 9 集群多库） | 支持（`NewConnectionDialog.vue`） | 支持（`backend/types/connection.go`，支持独立哨兵认证） | 支持（`database.entity.ts`，支持独立哨兵认证） |
| **TLS / mTLS 与 SNI 覆盖** | 支持（CA、客户端证书/私钥、PKCS#8 口令、SNI） | 支持 TLS/SSL（`NewConnectionDialog.vue`）；SNI 覆盖 `unverified` | 支持（`ConnectionSSL`：CA、证书/私钥、SNI、跳过校验） | 支持（`caCert`、`clientCert`、`tlsServername`） |
| **SSH 隧道** | 密码、私钥 + 口令、SSH Agent、`~/.ssh/config`、多跳 `ProxyJump` 链（最多 4 跳） | 密码、私钥 + 口令、SSH Agent（`NewConnectionDialog.vue`） | 密码、私钥 + 口令、SSH Agent（`ConnectionSSH`） | 密码、私钥（`ssh-options.entity.ts`）；Agent `unverified` |
| **Unix Socket 与应用代理** | Unix Socket（`host` 栏）；应用自身出站请求支持 HTTP / SOCKS5 代理 | `unverified` | Unix Socket（`Sock`）、HTTP / SOCKS5 代理（`ConnectionProxy`） | `unverified` |
| **分阶段链路诊断** | `DNS → TCP → SSH → TLS → AUTH → PING` 瀑布排查 | 仅测试连接（`README.md`） | 测试连接（`connection_service.go`） | 连接测试 |
| **服务端能力探测** | 连接后探测命令支持（`ServerFeatures`），菜单隐藏服务端不支持项、对 ACL 禁用项置灰并说明原因 | `unverified` | `unverified` | `HostingProvider` 识别（`database.entity.ts`） |
| **连接导入** | URI（`redis://`、`valkey://`）、Zedis JSON / `ZEDIS1.…` 加密口令串、ARDM `.ano`、Tiny RDM `connections.yaml`、Redis Insight、AWS ElastiCache / GCP Memorystore / Azure Cache CLI JSON | `connections.ano` | 连接导出/导入（`connections.yaml` / zip） | 数据库导入（`database-import/`） |

---

## 3. 值解码器与格式化

截至 2026-12-13 的源码核查（`A` = 自动检测，`M` = 手动选择，`DB` = 按库配置）：

| 解码器 / 能力 | Zedis | ARDM（`FormatViewer.vue`、`viewers/`） | Tiny RDM（`view_type.go`、`convert.go`） | Redis Insight（`keys.ts`、`decompressors.ts`、`valueFormatters.tsx`） |
| --- | --- | --- | --- | --- |
| **手动 “View as” 选择器** | 支持 —— 在 `Auto \| Plain \| Hex` 旁按会话选择，并支持按服务器持久化键模式规则（精确 / 前缀 / 后缀 / 正则，`view_as.rs`、`view_as_rules.rs`、`codec/mod.rs`） | 支持（`FormatViewer.vue` 中的 `selectedView` 下拉框） | 支持（独立的解码器 + 格式化器下拉框） | 支持（`KeyValueFormat` 选择器；格式化器需手动切换，压缩按库在 `DecompressionAndFormatters.tsx` 配置） |
| **多层嵌套包装剥离** | 自动剥离最多 2 层包装（`Base64` ⇄ `gzip` / `zlib` / `zstd` / `LZ4` / `Snappy`）后再解码内层 | 单层查看器选择 | 两阶段管线（`decodeWith` 解压/反序列化 → `autoViewAs` JSON/YAML/XML/Hex） | 按库配置压缩器（`DecompressionAndFormatters.tsx`）+ 手动格式化器 |
| **zlib（`78 xx`）** | **A + M**（`flate2::ZlibDecoder`，受解压上限保护） | **A + M**（`ViewerDeflate.vue`、`util.js`） | **M**（`deflate_convert.go` 使用 raw flate；zlib 头处理 `unverified`） | **DB**（`PHPGZCompress`，经 `pako.inflate`） |
| **Raw deflate** | **M**（`flate2::DeflateDecoder`） | **A + M**（`ViewerDeflateRaw.vue`、`util.js`） | **M**（`deflate_convert.go`；自动检测已注释） | 无（`KeyValueCompressor` 仅列 `PHPGZCompress`） |
| **Brotli** | **M**（`brotli-decompressor`，受大小上限保护） | **A + M**（`ViewerBrotli.vue`，`util.js` 试探解码） | **M**（`brotli_convert.go`；自动检测已注释） | **DB**（`brotli-dec-wasm`） |
| **LZ4 Frame（`04 22 4D 18`）** | **A + M**（`lz4_flex::frame`，另支持长度前缀 LZ4 block） | 无 | **A + M**（`lz4_convert.go`、`pierrec/lz4/v4`） | **DB**（`LZ4` 魔数 `4,34,77,24`，经 `lz4js`） |
| **gzip / zstd / Snappy** | **A + M** gzip、zstd、Snappy framed、xerial Snappy（`82 53 4E 41 50 50 59 00`）；**M** raw Snappy | **A + M** gzip；未见 zstd / Snappy | **A + M** gzip、zstd；`view_type.go` 未见 Snappy | **DB** gzip、zstd、Snappy（`decompressors.ts`） |
| **Protobuf（schema 与原始线格式）** | 已注册 `.proto` schema（精确/前缀/后缀/正则）+ 严格 **A / M** `protobuf (raw)`（仅非 UTF-8、长度 > 10 且 100% 消耗字节时自动识别，否则手动） | `.proto`（`protobufjs`）+ **A / M** `Rawproto`（`src/protobufRaw.js`，长度 > 10） | 无内置 Protobuf 解码器（需外部脚本） | **M** `Protobuf`（`valueFormatters.tsx` 使用 `rawproto`）；`.proto` 注册 `unverified` |
| **float32 / float64 / float16 / bfloat16 向量视图** | **M** `float32 LE` / `float64 LE` / `float16 LE` / `bfloat16 LE`（维度数、min/max/L2 范数及数值列表） | 独立 `Vector` 键查看器（`KeyContentVector.vue`）；String 内浮点数组查看器未见 | 无 | **M** `Vector 32-bit` / `Vector 64-bit`（`valueFormatters.tsx`） |
| **JSON / XML / YAML** | **A + M** JSON（含 JSONPath 与交互式 JSON 树）、XML、YAML | **A + M** JSON；未见 XML / YAML | **A + M** JSON / Unicode JSON / YAML / XML | **M** JSON（含 JSON 树）/ Markdown；未见 XML / YAML |
| **Java / Hessian2 / PHP / Pickle / MessagePack** | **A + M** Java（`AC ED 00 05`）、Hessian2（Dubbo `'C'` 类定义或非 UTF-8 容器安全自动检测，支持全量手动）、PHP `serialize()`、Pickle（2–5 自动，0–1 手动）、MessagePack（含标量手动） | **A + M** Java、PHP、Pickle、MessagePack | **A + M** PHP、Pickle、MessagePack；未见 Java | **M** Java、PHP、Pickle、MessagePack（含 LZ4 辅助） |
| **CBOR / BSON / JWT / 时间戳 / 图片** | **A + M** CBOR（RFC 8949）、BSON、JWT、URL/表单、Base64、Unix 时间戳、PNG/JPG/WEBP/SVG/GIF | Binary / Hex / Text（`viewers/`）；未见 CBOR / BSON / JWT | Base64、Hex、Binary、BitSet（`view_type.go`）；未见 CBOR / BSON / JWT | DateTime、HEX、Binary（`keys.ts`）；未见 CBOR / BSON / JWT |
| **集合元素自定义解码器** | 桌面端外部脚本解码器支持 String 键与 Hash/List/Set/ZSet 元素详情面板（非逐单元格触发），两者均支持可选 `encode_command` 双向写回 | Hash/List/Set/ZSet/Stream 编辑弹窗内嵌 `FormatViewer`（含 `ViewerCustom.vue`） | `GetHashValue` 等集合详情接口调用 `ConvertTo` 执行内置与 `CmdConvert` 自定义解码（`browser_service.go`） | UI 可视化插件系统（`PluginService`），非集合元素外部脚本解码 |
| **解码结果写回** | String 键与 Hash/List/Set/ZSet 元素（元素面板提供 **原始** 开关，Hash 字段名与 ZSet 分值保持原始）均支持对自动检测的精确可逆 `<= 2` 层包装（`gzip`、`zlib`、`zstd`、`Snappy` framed、`LZ4` frame/block、`Base64`）包裹 UTF-8 文本（`Text`/`JSON`/`XML`/`YAML`）直接编辑写回，另支持桌面端 `encode_command`；序列化格式、Brotli、xerial/raw Snappy、raw deflate、截断预览及手动 **View as** 保持只读（ADR 8） | 可在 `FormatViewer` / `ViewerCustom` 中直接编辑写回 | `SaveAs` 双向编解码写回（`convert.go`） | JSON/Unicode/ASCII/Msgpack/PHP/Markdown/DateTime 可写回；Protobuf/Java/Pickle/Vector/Hex 只读（`valueFormatters.tsx`） |

---

## 4. 可观测性与运维管理

| 功能 | Zedis | ARDM | Tiny RDM | Redis Insight |
| --- | --- | --- | --- | --- |
| **实时指标与历史** | GPU 图表 + 7 天本地持久化 + 8 项阈值告警 + 命令统计 + 原始 INFO 对比 | `Status.vue` 实时 INFO 卡片（无 7 天本地持久化图表） | `ServerInfo` 快照（`browser_service.go`） | `cluster-monitor/` 与概览指标 |
| **内存分析** | 在线 `SCAN` + **离线 `.rdb` 解析** + 数据字典 + 规则引擎 + 可选 OpenAI 兼容建议 | `MemoryAnalysis.vue`（在线扫描） | `backend/services/` 中未见 | `database-analysis/`（在线 `KeysScanner`；无离线 RDB） |
| **慢日志与延迟** | 慢日志 ↔ Latency 关联 + Valkey `COMMANDLOG` + `MEMORY`/`LATENCY DOCTOR` + `SCRIPT SHOW` | `SlowLog.vue` | `GetSlowLogs`（`browser_service.go`） | `slow-log/` 模块 |
| **`MONITOR` 与客户端管理** | 多主 `MONITOR`（过滤自身、有限采样、只读回放）+ `CLIENT LIST`（`All`/`By IP`/`By User`、缓冲告警、`CLIENT PAUSE`/`KILL`） | `CliTab.vue` 内置 `monitor` 模式；客户端列表 `unverified` | `monitor_service.go`、`GetClientList`（`browser_service.go`） | `profiler/`（`MONITOR`） |
| **热点 Key 与按值搜索** | `HOTKEYS`（Redis 8.6+）+ 受控按值搜索 | `src/components/` 中未见 | `backend/services/` 中未见 | `unverified` |
| **集群 / 哨兵 / ACL / 持久化** | 集群树 + 槽位图 + 负载 + 重分片（含 Valkey 9 / Redis 8.4 原子迁移）、哨兵管理、主从复制、完整 ACL 编辑器 + `ACL DRYRUN`/`LOG`、RDB/AOF 面板、键空间事件、排查报告 | 支持集群/哨兵连接；未见 ACL/持久化/重分片专用界面 | 支持集群/哨兵连接；未见 ACL/持久化/重分片专用界面 | `redis-sentinel/`、`cluster-monitor/`；`modules/` 中未见独立 ACL 编辑器 |
| **扩展模块** | RediSearch（`FT.*`）、Functions（`FCALL`）、Streams + PEL + IDMP、Vector Set KNN、地理地图、TimeSeries + `TS.MRANGE`、Bloom/Cuckoo/CMS/Top-K/t-digest | Streams、ReJSON、TimeSeries、Vector、Array（`src/components/contents/`） | Streams（`AddStreamValue`、`RemoveStreamValues`） | RediSearch、ReJSON、TimeSeries、Streams、Vector Set、Graph（`keys.ts`、`browser/`） |
| **Valkey 支持** | Redis 与 Valkey 独立版本阈值（`floors.rs`）、`COMMANDLOG`、原子槽迁移、集群多库 | 可连接（`ioredis`）；无 Valkey 专用面板 | 可连接（`go-redis`）；无 Valkey 专用面板 | `HostingProvider.VALKEY`（`database.entity.ts`） |

---

## 5. 生产安全与隐私

| 保护机制 | Zedis | ARDM | Tiny RDM | Redis Insight |
| --- | --- | --- | --- | --- |
| **环境标签与生产写锁** | Dev / UAT / Prod 标签；Prod 默认锁写（每次解锁 15 分钟，Bridge 服务端同步强制） | 无生产写锁窗口 | 无生产写锁窗口 | `Environment.Production` 标签（`database.entity.ts`） |
| **生产环境二次输入确认** | Prod 高危命令需完整输入服务器名（`TypedConfirm`）；`.danger()` 弹窗使用 `⌘↩ / Ctrl+↩` 确认（`danger_confirm.rs`） | 普通确认弹窗 | 普通确认弹窗（`DeleteKeyDialog.vue`、`FlushDbDialog.vue`） | `Environment.Production` 触发 `TypeToConfirmModal`（支持按会话按命令跳过，`ProductionWriteConfirmationProvider.tsx`） |
| **只读模式** | 连接配置级只读、会话临时只读、Web RBAC `ReadOnly` 角色 | `connectionReadOnly` 开关（`src/redisClient.js`） | `ConnectionConfig` 中未见 | `unverified` |
| **凭据存储** | 按机器密钥加密（macOS Keychain / Windows 凭据管理器 / Linux `0600` 文件，或 Bridge `master.key`） | `localStorage` 明文 JSON（`src/storage.js`） | `connections.yaml` 明文 YAML（`backend/storage/connections.go`） | `EncryptionService`（`keytar` / 密钥 / 明文，`encryption.service.ts`） |
| **CAS 写保护与回收站** | `SET … IFEQ` 乐观锁保存（Redis 8.4+ / Valkey 8.1+）；本地 24h 回收站 | 无 | 无 | `unverified` |
| **遥测** | 零遥测（仅可关闭的更新检查与用户自配 AI 接口） | `unverified` | 桌面端包含 Google Analytics（`backend/services/ga_service.go`；`main_web.go` 中关闭） | 含遥测模块（`redisinsight/api/src/modules/analytics/telemetry.base.service.ts`） |

---

## 6. Web 部署、RBAC 与 MCP

| 能力 | Zedis（`zedis-bridge`） | ARDM | Tiny RDM（`main_web.go`） | Redis Insight（`Dockerfile`） |
| --- | --- | --- | --- | --- |
| **自托管 Web UI** | 支持（`vicanso/zedis-web`，WebAssembly + Rust Bridge） | 无 | 支持（`ghcr.io/tiny-craft/tiny-rdm`，Gin + WebSocket） | 支持（Docker 镜像，NestJS + React） |
| **多用户账号与 RBAC** | 支持（`Admin` / `Full` / `ReadOnly` 角色、按服务器 `:ro` 与可见性规则、邀请链接、审批注册、反向代理 SSO、锁定演示账号） | 不适用 | 单管理员登录（`backend/api/auth.go` 中的 `ADMIN_USERNAME` / `ADMIN_PASSWORD`） | `redisinsight/api/src/modules/` 中未见多用户 RBAC 模块 |
| **审计日志与 Webhook** | JSON 审计日志（`--audit-log`、`--audit-writes`）+ 飞书 / 钉钉 / 企业微信 / Slack Webhook | 不适用 | 无 | 无 |
| **内置 MCP 服务** | 支持 —— 只读 `POST /v1/mcp`，独立只读令牌与 10 个 Redis 工具 | 无 | 无 | 无（仓库根目录 `mcp.json` 仅为开发 IDE 的 MCP 配置） |

---

## 7. 开源协议

| 客户端 | 协议 |
| --- | --- |
| **Zedis** | `Apache-2.0`（`LICENSE`） |
| **Another Redis Desktop Manager** | `MIT`（`LICENSE`） |
| **Tiny RDM** | `GPL-3.0`（`LICENSE`） |
| **Redis Insight** | `SSPL` — Server Side Public License v1（`LICENSE`、`package.json`） |
