中文 | [English](./CUSTOM_DECODER.md) · [← 返回 README](../README_zh.md)

# 自定义解码器（Custom Decoders）

Zedis 已内置支持 MessagePack、Protobuf（支持绑定 `.proto` 或无 schema 的 `protobuf (raw)`）、Java 原生序列化（`0xAC ED 00 05`）、Python Pickle（0–5 协议）、BSON、CBOR、PHP `serialize()`、JWT、Base64、URL 编码、XML、YAML、Unix 时间戳、浮点向量、图片以及 GZIP / Zlib / Deflate / Brotli / ZSTD / Snappy（framed、raw、xerial）/ LZ4 解压。当你的业务使用了私有二进制协议、自定义包头，或需要业务类表才能反序列化的格式（例如 Java FST、Kryo、Redisson 自定义封包、Hessian、Ruby Marshal 等）时，可以在桌面端配置**自定义解码器**，通过外部命令或脚本完成解码，并支持可选的编辑回写。

> **仅桌面端支持。** 自定义解码器会在本机执行外部 Shell 命令，因此浏览器 / Web 版不提供此功能。

- [适用范围与解码优先级](#适用范围与解码优先级)
- [创建自定义解码器](#创建自定义解码器)
- [占位符与安全模型](#占位符与安全模型)
- [执行约定、限制与回退机制](#执行约定限制与回退机制)
- [双向编辑回写（编码命令）](#双向编辑回写编码命令)
- [实用示例](#实用示例)
- [通过 JSON 导入 / 导出共享规则](#通过-json-导入--导出共享规则)
- [常见问题排查](#常见问题排查)

---

## 适用范围与解码优先级

- **作用于 String 键**：打开 String 类型的键时，Zedis 按固定优先级依次执行解码管线：
  1. **Protobuf 查看器** —— 匹配该键的已注册 `.proto` schema
  2. **自定义解码器** —— 匹配该键的已配置 Shell 命令
  3. **原生格式检测与两层嵌套剥离** —— 自动剥离最多两层外层包装（`Base64` ⇄ `gzip` / `zlib` / `zstd` / `LZ4` frame 与长度前缀 block / `Snappy` framed 与 `xerial` Snappy），并识别 MessagePack、CBOR、Unix 时间戳、图片、Java 原生序列化、Python Pickle（2–5 协议）与 BSON
  4. **Protobuf 原始线格式**（`protobuf (raw)`）—— 未命中 `.proto` 绑定且非 UTF-8、长度 > 10 字节并 100% 消耗字节时严格解析
  5. **文本编码** —— JWT、PHP `serialize()`、URL / 表单编码、Base64、XML、YAML
  6. **纯文本 / 美化 JSON** 兜底
- **关于集合元素（`Hash`、`List`、`Set`、`Sorted Set`）**：
  - **表格单元格**仍只走 Zedis 快速内置解码管线，绝不会逐行/逐单元格派生外部脚本进程。
  - **元素详情面板**（在桌面端点击查看单条记录/成员详情时）：若某个自定义解码器的**匹配模式**命中当前集合键名，Zedis 会对该元素的原始字节执行 **Shell 命令**，并在详情预览中以 `script` 徽章展示结果（输出为 JSON 时自动支持语法高亮与树形视图；若执行失败或超时则自动回退到原生解码）。在详情面板手动切换 **查看为（View as）** 格式时，会在当前会话内临时覆盖自定义脚本。
- **默认只读**：未配置**编码命令（可选）**时，解码结果为只读预览（格式徽章显示 `script`；String 键可切到 **Hex** 视图修改字节，集合元素可通过表单中的 **原始（Raw）** 开关编辑存储字节）。一旦配置**编码命令**，不仅 String 键的值编辑器会解锁编辑并回写，**Hash / List / Set / ZSet** 元素面板也会自动填充解码后的值/成员并支持编码回写（Hash 字段名与 ZSet 分值保持原始形式，且可随时用 **原始** 开关切换回字节编辑）。

---

## 创建自定义解码器

1. 打开窗口右上角菜单，进入 **设置 → 自定义解码器**（英文界面为 **Settings → Custom decoders**）。
2. 点击 **添加**，填写规则表单：
   - **服务器名称**：选择该规则生效的连接（按已保存的服务器维度隔离）。
   - **名称**：规则显示名称，会出现在规则列表以及解码失败提示中。
   - **匹配模式** 与 **模式**：决定哪些键名会触发该解码器：
     - `Prefix`：前缀匹配（例如 `session:` 或 `cache:user:`）
     - `Suffix`：后缀匹配（例如 `:pb` 或 `.fst`）
     - `Regex`：正则匹配（使用 Rust `regex` 语法，例如 `^tenant:\d+:profile$`）
     - `Exact`：精确匹配完整键名
   - **Shell 命令**：解码命令模板。macOS / Linux 下通过 `sh -c` 执行，Windows 下通过 `cmd /v:on /c` 执行。输入框下方提供 9 个**模板**快捷按钮（`Base64`、`Python Pickle`、`Ruby Marshal`、`PHP serialize`、`Protobuf (decode_raw)`、`ZIP`、`Brotli`、`Hex dump`、`Java serialized`），点击即可一键填入（需本机 `PATH` 中已安装对应命令行工具）。
   - **编码命令（可选）**：保存编辑内容时用于把文本重新编码成原始字节的命令模板；留空则为**仅解码**（只读预览）。
3. 点击 **保存**。

---

## 占位符与安全模型

在 **Shell 命令** 和 **编码命令** 中可使用以下 5 个占位符：

| 占位符 | 传入内容 | 传递方式 | 适用场景 |
| --- | --- | --- | --- |
| `{RAW_FILE}` | 原始字节（完整二进制） | 临时文件路径（执行结束后自动清理） | **强烈推荐**：所有二进制格式、含 `\0` 字节或大体积数据 |
| `{HEX_FILE}` | 小写十六进制字符串 | 临时文件路径 | 需要从文件读取 hex 的工具 |
| `{HEX}` | 小写十六进制字符串 | 长度 `<= 8,000` 个字符（`4,000` 字节）时内联展开；超出后自动改传临时文件路径 | 小体积二进制调试 |
| `{KEY}` | Redis 键名 | 环境变量引用（Unix 为 `"$ZEDIS_KEY"`，Windows 为 `!ZEDIS_KEY!`） | 根据键名区分结构的脚本 |
| `{VALUE}` | 原始值按 UTF-8 有损转换后的文本 | 环境变量引用（Unix 为 `"$ZEDIS_VALUE"`，Windows 为 `!ZEDIS_VALUE!`） | 短文本内容 |

### 键名与键值绝不参与命令行语法解析

由于匹配到键名后打开 key 就会自动触发解码，而 Redis 中的键名与键值可能包含引号、分号、`$()`、反引号等字符，因此 Zedis 绝不把 `{KEY}` 和 `{VALUE}` 直接拼接进命令字符串：

- **macOS / Linux**（`sh -c`）：仅当模板中出现 `{KEY}` / `{VALUE}` 时才导出对应环境变量，并将占位符替换为 `"$ZEDIS_KEY"` / `"$ZEDIS_VALUE"`，Shell 先完成语法解析再读取变量内容。
- **Windows**（`cmd /v:on /c`）：启用延迟变量扩展，将占位符替换为 `!ZEDIS_KEY!` / `!ZEDIS_VALUE!`。
- 如果你在模板里自己给占位符加了外层引号（例如 `'{KEY}'` 或 `"{VALUE}"`），Zedis 会自动剥去外层多余引号以免阻止变量展开。
- **NUL 字节与环境变量大小限制**：环境变量不能包含 `\0`（导出 `ZEDIS_KEY` / `ZEDIS_VALUE` 时会自动过滤 `\0`），且受操作系统单变量长度限制（Linux 上通常约 128 KiB）。因此**二进制数据或大值请一律使用 `{RAW_FILE}`**。
- **Windows 字面量 `!` 注意**：由于启用了 `/v:on`，命令模板里如果需要字面量 `!`，请转义写成 `^!`。

---

## 执行约定、限制与回退机制

- **标准输入关闭（`stdin = null`）**：不要编写直接等待 `stdin` 的命令而不做重定向；请通过参数传入 `{RAW_FILE}`，或使用 `< {RAW_FILE}` 重定向输入。
- **执行成功（退出码 `0`）**：Zedis 读取命令输出的 `stdout`（按 UTF-8 显示）并展示在值编辑器中，格式徽章为 `script`。如果脚本输出的是合法 JSON，编辑器会自动高亮并支持 JSON 树形查看。
- **失败或超时自动回退**：若命令启动失败、返回非零退出码或超时，Zedis 会弹出包含规则名称和 `stderr` 的提示，并**自动回退到原生格式检测**，确保不会因为脚本报错导致编辑器空白。
- **运行保护上限**：
  - **超时上限**：每次执行最多 `5 秒`（`SCRIPT_TIMEOUT`）。
  - **最大 stdout**：`4 MiB`（`MAX_SCRIPT_OUTPUT`），超出部分会被截断。
  - **最大 stderr**：`64 KiB`（`MAX_SCRIPT_STDERR`）。
  - **管道收尾宽限**：进程退出后最多等待 `2 秒`（`DRAIN_GRACE`）读取残留管道输出，防止子进程持有 `stdout` 拖死界面。

---

## 双向编辑回写（编码命令）

当规则配置了 **编码命令（可选）** 后：

1. 打开匹配的 String 键——或在桌面端选中匹配的 **Hash / List / Set / ZSet** 键中的某条记录/成员——Zedis 用 **Shell 命令**解码并解锁解码文本编辑（在集合元素面板中，表单会以解码后的值或成员作为初始内容，Hash 字段名与 ZSet 分值保持原样，且旁边的 **原始（Raw）** 开关仍可随时切回原始字节编辑）。
2. 点击 **保存**（或元素面板中的 **更新**）后，Zedis 在后台执行 **编码命令**，将编辑器/表单中**修改后的 UTF-8 文本**通过 `{RAW_FILE}` / `{VALUE}` 传入（同时支持 `{KEY}`）。
3. Zedis **按原始字节原样读取编码命令的 `stdout`**（二进制安全，不会二次转码），并写回 Redis（String 走 `SET`，集合元素走 `HSET` / `LSET` / `SREM`+`SADD` / `ZREM`+`ZADD`）。
4. 对 String 键写回成功后，Zedis 会对新写入的字节再执行一次 **Shell 命令**，让编辑器与实际存储保持一致。
5. 若 **编码命令** 返回非零退出码或超时，Zedis 会弹出错误提示并**中止写入 Redis**，同时保留表单草稿以便修正，Redis 原数据不会被修改。

---

## 实用示例

### 1. 双向 Base64（macOS / Linux）

- **Shell 命令（解码）**：
  ```sh
  base64 --decode {RAW_FILE}
  ```
- **编码命令（回写）**：
  ```sh
  base64 < {RAW_FILE}
  ```
*（注：Linux 的 GNU `base64` 默认每 76 列换行，若业务要求单行无换行可加 `-w 0`。）*

### 2. 双向 Brotli 解压 / 压缩

- **Shell 命令（解码）**：
  ```sh
  brotli -dc {RAW_FILE}
  ```
- **编码命令（回写）**：
  ```sh
  brotli -c {RAW_FILE}
  ```

### 3. 使用 Python 脚本解码自定义二进制 / CBOR / 带自定义包头的数据

编写脚本（例如 `~/.config/zedis/decode_cbor.py`），通过绝对路径调用：

```python
#!/usr/bin/env python3
import json
import sys
import cbor2  # pip install cbor2

with open(sys.argv[1], "rb") as f:
    raw = f.read()

# 示例：跳过 4 字节自定义包头后再解 CBOR
payload = cbor2.loads(raw[4:])
print(json.dumps(payload, indent=2, ensure_ascii=False, default=str))
```

- **Shell 命令**：
  ```sh
  /usr/bin/python3 /path/to/decode_cbor.py {RAW_FILE}
  ```

### 4. 使用 Python 或 Java CLI 解析 Java / Redisson / Kryo 二进制数据

Redisson 的 `SerializationCodec`（`0xAC ED 00 05`）和 `SnappyCodecV2`（`0x82 SNAPPY 00`）已由 Zedis 内置自动识别并解码。对于其他 JVM 编码器 —— 例如 **Kryo**（`Kryo5Codec`）、**Java FST**，或带 4 字节大端解压长度前缀的 **Redisson `LZ4Codec`** —— 可以通过自定义解码器查看：

- **零依赖 Python 3 检查脚本**（已在 Python 3.14 验证：解析 4 字节大端头，若本机安装了 `pip install lz4` 则自动解压 Redisson 大端 LZ4 数据块，并提取 Kryo/Java 字节流中的类名与可读文本片段输出为 JSON）：

```python
#!/usr/bin/env python3
import json
import re
import struct
import sys

with open(sys.argv[1], "rb") as f:
    raw = f.read()

result = {"byte_len": len(raw)}
if len(raw) >= 4:
    prefix = struct.unpack(">I", raw[:4])[0]
    result["be_u32_prefix"] = prefix
    # Redisson LZ4Codec 会在块前写入 4 字节大端未压缩长度
    if 0 < prefix <= 32 * 1024 * 1024:
        try:
            import lz4.block
            body = lz4.block.decompress(raw[4:], uncompressed_size=prefix)
            result["lz4_text"] = body.decode("utf-8", errors="replace")
        except ImportError:
            pass
        except Exception as exc:
            result["lz4_note"] = str(exc)

strings = [
    m.group(0).decode("utf-8", errors="replace")
    for m in re.finditer(rb"[\x20-\x7e]{4,}", raw)
]
if strings:
    result["readable_strings"] = strings

if len(raw) > 4 and raw[4:].lstrip().startswith((b"{", b"[")):
    try:
        result["payload"] = json.loads(raw[4:].decode("utf-8"))
    except Exception:
        pass

print(json.dumps(result, indent=2, ensure_ascii=False))
```

- **Shell 命令**（同时适用于 String 键和 Hash / List / Set / ZSet 元素详情面板）：
  ```sh
  /usr/bin/python3 /path/to/inspect_jvm_blob.py {RAW_FILE}
  ```

- **通过 Java CLI 做完整 POJO 反序列化**：Kryo 与 FST 流通常会引用业务代码里注册的数字类 ID，完整还原字段结构需使用包含业务 POJO 依赖与类注册表的辅助 JAR 或编译二进制工具：
  ```sh
  /path/to/java -jar /path/to/kryo-fst-cli.jar {RAW_FILE}
  ```

> **注意 5 秒超时限制。** 较重的 JVM 冷启动在首次调用时可能会接近甚至超过 5 秒。建议尽量减小依赖体积、编译为 GraalVM `native-image` 原生可执行文件，或者在本地起一个常驻解码服务并通过 `curl` 调用（如 `curl -sf --data-binary @{RAW_FILE} http://127.0.0.1:18080/decode`）。

---

## 通过 JSON 导入 / 导出共享规则

在 **设置 → 自定义解码器** 页面右下角，可通过 **导出** 和 **导入** 在团队内共享解码规则：

- **文件格式**：JSON 数组（或单个 JSON 对象），单个导入文件上限为 **4 MiB**：
  ```json
  [
    {
      "server_id": "local-redis",
      "name": "Brotli JSON",
      "shell_command": "brotli -dc {RAW_FILE}",
      "encode_command": "brotli -c {RAW_FILE}",
      "match_pattern": "br:",
      "mode": "Prefix"
    }
  ]
  ```
- **`mode` 可选值**：`"Prefix"`、`"Suffix"`、`"Regex"`、`"Exact"`。
- **`encode_command`**：可选字段（留空或省略表示仅解码）。
- **导入时的 `server_id` 自动映射**：如果导入 JSON 中的 `server_id` 为空，或在当前机器上找不到对应 ID 的连接，Zedis 会自动将其归属到当前打开的连接。
- 此外，**设置 → 本地数据** 中的整机备份导出/导入也会一并包含自定义解码器规则。

---

## 常见问题排查

- **从 Finder / 桌面图标启动后提示 `command not found`**：macOS / Linux 图形界面应用的环境变量 `PATH` 通常很精简，不包含 Homebrew（`/opt/homebrew/bin`）、`pyenv`、`nvm` 或 `~/.local/bin`。请在命令中使用工具的**完整绝对路径**（如 `/opt/homebrew/bin/brotli`）。
- **提示 `script timed out after 5000ms`**：通常是脚本/JVM 启动超过 5 秒、脚本误在等待 `stdin` 输入（未读取 `{RAW_FILE}`），或者命令在后台派生了未关闭 `stdout` 的子进程。
- **使用 `{VALUE}` 解码二进制数据时字节损坏**：`{VALUE}` 会做 UTF-8 有损转换并过滤 `\0` 字节。二进制数据请务必改用 **`{RAW_FILE}`**。
- **同一批 key 被别的规则拦截**：若多个规则的模式都能匹配同一个 key，请收窄 `match_pattern`（使用更具体的前缀、后缀或正则），避免规则重叠。
