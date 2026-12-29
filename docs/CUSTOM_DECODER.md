[中文](./CUSTOM_DECODER_zh.md) | English · [← Back to README](../README.md)

# Custom Decoders

Zedis includes built-in decoders for MessagePack, Protobuf (with schema or schema-less `protobuf (raw)`), Java Serialization (`0xAC ED 00 05`), Python Pickle (protocols 0–5), BSON, CBOR, PHP `serialize()`, JWT, Base64, URL encoding, XML, YAML, timestamps, floating-point vectors, images, and GZIP/Zlib/Deflate/Brotli/ZSTD/Snappy (framed, raw, xerial)/LZ4 compression. When your application uses an internal binary format, custom wrapper header, or another schema-bound serialization protocol (such as Java FST, Kryo, Redisson envelopes, Hessian, or Ruby Marshal), you can configure a **Custom decoder** in the desktop app to pipe values through an external CLI tool or script.

> **Desktop app only.** Custom decoders execute local shell commands on your machine and are therefore unavailable in the browser/Web version.

- [Scope and Pipeline Priority](#scope-and-pipeline-priority)
- [Creating a Custom Decoder](#creating-a-custom-decoder)
- [Placeholders and Security Model](#placeholders-and-security-model)
- [Execution Contract, Limits, and Fallback](#execution-contract-limits-and-fallback)
- [Bidirectional Write-Back (`Encode command`)](#bidirectional-write-back-encode-command)
- [Practical Examples](#practical-examples)
- [Sharing Rules via JSON Import / Export](#sharing-rules-via-json-import--export)
- [Troubleshooting](#troubleshooting)

---

## Scope and Pipeline Priority

- **Applies to String keys**: When opening a String key, Zedis runs its decode pipeline in a deterministic order:
  1. **Protobuf viewer** — a registered `.proto` schema matching the key
  2. **Custom decoder** — a configured shell command matching the key
  3. **Native format detection & 2-layer wrapper peeling** — peels up to two outer layers (`Base64` ⇄ `gzip` / `zlib` / `zstd` / `LZ4` frame & size-prepended block / `Snappy` framed & `xerial` Snappy) and detects MessagePack, CBOR, Unix timestamps, images, Java Serialization, Python Pickle (protocols 2–5), and BSON
  4. **Protobuf raw wire** (`protobuf (raw)`) — strict wire walk when non-UTF-8, > 10 bytes, 100% consumed, and no `.proto` binding matched
  5. **Text encodings** — JWT, PHP `serialize()`, URL/form encoding, Base64, XML, YAML
  6. **Text / pretty-printed JSON** fallback
- **Collection elements (`Hash`, `List`, `Set`, `Sorted Set`)**:
  - **Table cells** stay fast and run only Zedis's built-in decoders (never spawning external scripts per row/cell).
  - **Element detail panel** (when inspecting a single row/member on desktop): if a custom decoder rule's `Match pattern` matches the collection key name, Zedis runs **Shell command** on that element's raw bytes and displays the `script` preview (with JSON highlighting / Tree view when output is JSON, falling back to native decoding on error or timeout). Selecting a manual **View as** format overrides the custom script for that element during the session.
- **Read-only by default**: Without an **Encode command**, the decoded result is a read-only preview (the badge displays `script`; edit raw bytes in **Hex** mode for Strings or via the **Raw** toggle in the element panel). Adding an **Encode command** unlocks decoded editing and write-back both from the String value editor and from the **Hash / List / Set / Sorted Set** element edit form (while Hash field names and ZSet scores stay raw, and the **Raw** toggle switches back to stored bytes anytime).

---

## Creating a Custom Decoder

1. Open the top-right application menu and go to **Settings → Custom decoders**.
2. Click **Add** to open the rule form and fill in the fields:
   - **Server name**: Selects which saved Redis/Valkey connection this rule applies to.
   - **Name**: A human-readable rule name shown in the table and in error notifications.
   - **Match pattern** and **Mode**: Controls which key names trigger the decoder:
     - `Prefix`: matches keys starting with the pattern (e.g. `session:` or `cache:user:`)
     - `Suffix`: matches keys ending with the pattern (e.g. `:pb` or `.fst`)
     - `Regex`: matches keys using Rust `regex` syntax (e.g. `^tenant:\d+:profile$`)
     - `Exact`: matches one exact key name
   - **Shell command**: The decode command template executed via `sh -c` on macOS/Linux or `cmd /v:on /c` on Windows. Below the input, **starter template chips** can prefill commands for common tools (`Base64`, `Python Pickle`, `Ruby Marshal`, `PHP serialize`, `Protobuf (decode_raw)`, `ZIP`, `Brotli`, `Hex dump`, `Java serialized` — each assumes the corresponding tool is available on `PATH`).
   - **Encode command (optional)**: An inverse command template used when saving edits back to Redis. Leave empty for read-only preview (`Decode only`).
3. Click **Save**.

---

## Placeholders and Security Model

Zedis supports five placeholders inside `Shell command` and `Encode command`:

| Placeholder | Content | How it is passed | Best used for |
| --- | --- | --- | --- |
| `{RAW_FILE}` | Exact raw bytes of the value | Path to a temporary file (auto-cleaned after exit) | **Recommended** for binary data, arbitrary bytes, NUL bytes, and large values |
| `{HEX_FILE}` | Lowercase hex string of the raw bytes | Path to a temporary file | Tools that expect hex input from a file |
| `{HEX}` | Lowercase hex string of the raw bytes | Inline text if `<= 8,000` hex chars (`4,000` bytes); automatically switches to a temp file path if larger | Small binary inspections |
| `{KEY}` | Redis key name | Out-of-band env var (`"$ZEDIS_KEY"` on Unix, `!ZEDIS_KEY!` on Windows) | Passing the key name to a script that routes schemas by key |
| `{VALUE}` | Lossy UTF-8 text of the value | Out-of-band env var (`"$ZEDIS_VALUE"` on Unix, `!ZEDIS_VALUE!` on Windows) | Short UTF-8 text values |

### Key and value never touch command-line parsing

Because a custom decoder triggers automatically when you open a matching key, both `{KEY}` and `{VALUE}` come from Redis server data that could contain shell metacharacters (such as quotes, `$()`, backticks, or semicolons). Zedis never interpolates `{KEY}` or `{VALUE}` as raw command-line text:

- On **macOS / Linux** (`sh -c`), Zedis sets `ZEDIS_KEY` / `ZEDIS_VALUE` only when those placeholders are used and replaces `{KEY}` / `{VALUE}` with `"$ZEDIS_KEY"` / `"$ZEDIS_VALUE"`.
- On **Windows** (`cmd /v:on /c`), Zedis enables delayed expansion and replaces them with `!ZEDIS_KEY!` / `!ZEDIS_VALUE!`.
- If you wrapped a placeholder in quotes yourself (`'{KEY}'` or `"{VALUE}"`), Zedis strips that outer pair cleanly so expansion still works as intended.
- **NUL bytes and size limits**: Environment variables cannot contain `\0` bytes (Zedis strips NUL bytes from `ZEDIS_KEY` / `ZEDIS_VALUE`) and are subject to OS limits (~128 KiB per variable on Linux). Always use **`{RAW_FILE}`** for binary payloads or large strings.
- **Windows literal `!` note**: Because Windows runs with `/v:on`, a literal exclamation mark `!` in a command template must be escaped as `^!`.

---

## Execution Contract, Limits, and Fallback

- **`stdin` is closed (`null`)**: Do **not** write scripts that block reading `stdin` without redirecting `{RAW_FILE}`. Use `{RAW_FILE}` as a file argument or redirect `< {RAW_FILE}`.
- **Success (`exit 0`)**: `stdout` (interpreted as UTF-8, lossy if needed) is displayed in the value editor with the `script` format badge. Pretty-printed JSON output works directly with Zedis's JSON syntax highlighting and JSON Tree view.
- **Failure or timeout**: If the command fails to spawn, exits non-zero, or times out, Zedis displays a notice naming the rule and `stderr`, then **falls back to native format detection** so a broken rule never leaves you with a blank editor.
- **Runtime limits**:
  - **Timeout**: `5 seconds` per execution (`SCRIPT_TIMEOUT`).
  - **Max stdout**: `4 MiB` (`MAX_SCRIPT_OUTPUT`); output beyond 4 MiB is truncated and logged.
  - **Max stderr**: `64 KiB` (`MAX_SCRIPT_STDERR`).
  - **Pipe drain grace**: `2 seconds` after process exit (`DRAIN_GRACE`) in case a background child process kept `stdout` open.

---

## Bidirectional Write-Back (`Encode command`)

When **Encode command** is filled in:

1. Opening a matching String key — or selecting a row/member in a matching **Hash / List / Set / Sorted Set** key on desktop — decodes it via **Shell command** and unlocks decoded editing (in the collection element panel, the form seeds the decoded value/member while Hash field names and ZSet scores stay raw, and a **Raw** switch lets you edit the stored bytes instead).
2. When you click **Save** (or **Update** in the element panel), Zedis runs **Encode command** in the background, passing the **edited UTF-8 text** as `{RAW_FILE}` / `{VALUE}` (and the key name as `{KEY}`).
3. Zedis reads the encoder's **raw `stdout` bytes** (binary-safe — it does not re-encode stdout as text) and writes them back to Redis (`SET` for Strings, `HSET` / `LSET` / `SREM`+`SADD` / `ZREM`+`ZADD` for collection elements).
4. For String keys, Zedis re-runs **Shell command** on the newly written bytes so the editor reflects the canonical decoded view.
5. If **Encode command** exits non-zero or times out, Zedis shows an error notification and **aborts the Redis write**, keeping your draft open and leaving Redis untouched.

---

## Practical Examples

### 1. Bidirectional Base64 (macOS / Linux)

- **Shell command**:
  ```sh
  base64 --decode {RAW_FILE}
  ```
- **Encode command**:
  ```sh
  base64 < {RAW_FILE}
  ```
*(Note: `base64` on Linux wraps at 76 columns by default; add `-w 0` on GNU `base64` if your application expects a single line without line breaks.)*

### 2. Bidirectional Brotli Compression

- **Shell command**:
  ```sh
  brotli -dc {RAW_FILE}
  ```
- **Encode command**:
  ```sh
  brotli -c {RAW_FILE}
  ```

### 3. Python Script for Custom Binary / CBOR / Custom Header

Write a small script (e.g. `~/.config/zedis/decode_cbor.py`) and call it by absolute path:

```python
#!/usr/bin/env python3
import json
import sys
import cbor2  # pip install cbor2

with open(sys.argv[1], "rb") as f:
    raw = f.read()

# Example: skip a 4-byte custom header before decoding CBOR
payload = cbor2.loads(raw[4:])
print(json.dumps(payload, indent=2, ensure_ascii=False, default=str))
```

- **Shell command**:
  ```sh
  /usr/bin/python3 /path/to/decode_cbor.py {RAW_FILE}
  ```

### 4. Inspecting Java / Redisson / Kryo Blobs with Python or a Java CLI

Redisson's `SerializationCodec` (`0xAC ED 00 05`) and `SnappyCodecV2` (`0x82 SNAPPY 00`) are handled by Zedis's built-in decoders. Other JVM codecs — such as **Kryo** (`Kryo5Codec`), **Java FST**, or **Redisson `LZ4Codec`** (4-byte big-endian uncompressed length header instead of little-endian) — require custom decoding:

- **Zero-dependency Python 3 inspector** (verified with Python 3.14; skips custom headers, optionally decompresses Redisson big-endian LZ4 blocks if `pip install lz4` is installed, and extracts embedded class names and readable strings for Kryo/Java payloads):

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
    # Redisson LZ4Codec stores a 4-byte big-endian uncompressed size prefix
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

- **Shell command** (applies cleanly to both String keys and inspected Hash/List/Set/ZSet elements):
  ```sh
  /usr/bin/python3 /path/to/inspect_jvm_blob.py {RAW_FILE}
  ```

- **Full POJO deserialization via Java CLI**: Kryo and FST streams often reference numeric class registration IDs defined in application code, so full field-level decoding requires a small helper JAR or compiled binary carrying your project POJO classes and Kryo registrations:
  ```sh
  /path/to/java -jar /path/to/kryo-fst-cli.jar {RAW_FILE}
  ```

> **Watch the 5-second timeout.** A heavy JVM cold start can approach or exceed 5 seconds on the first invocation. To keep decoding snappy, prefer a lightweight CLI with minimal classpath, a GraalVM `native-image` binary, or a tiny local HTTP/Unix-socket helper script invoked with `curl` (`curl -sf --data-binary @{RAW_FILE} http://127.0.0.1:18080/decode`).

---

## Sharing Rules via JSON Import / Export

In **Settings → Custom decoders**, use **Export** and **Import** to share decoder rules across a team:

- **Format**: A JSON array (or a single JSON object) up to **4 MiB**:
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
- **`mode` values**: `"Prefix"`, `"Suffix"`, `"Regex"`, `"Exact"`.
- **`encode_command`**: Optional (`""` or omitted means decode-only).
- **`server_id` mapping on import**: If an imported entry's `server_id` is empty or does not match any saved server on the recipient's machine, Zedis automatically maps it to the currently active server connection.
- Custom decoders are also included when exporting/importing machine-local backups under **Settings → Local data**.

---

## Troubleshooting

- **`command not found` when launching Zedis from Finder / Desktop Launcher**: GUI apps on macOS and Linux often inherit a minimal `PATH` that omits Homebrew (`/opt/homebrew/bin`), `pyenv`, `nvm`, or user bins (`~/.local/bin`). Use the **full absolute path** to the binary in `Shell command` (e.g. `/opt/homebrew/bin/brotli` instead of `brotli`).
- **`script timed out after 5000ms`**: Either the tool takes longer than 5 seconds to start/run, or it tried to read from `stdin` instead of `{RAW_FILE}`, or it spawned a background daemon that inherited `stdout`. Ensure the command reads `{RAW_FILE}` and exits cleanly.
- **Corrupted binary bytes when using `{VALUE}`**: `{VALUE}` converts bytes via lossy UTF-8 and strips NUL (`\0`) bytes. Always use **`{RAW_FILE}`** for binary formats.
- **Wrong rule matched**: When multiple rules match the same key name, keep `match_pattern` specific (prefix/suffix/regex) so rules do not overlap.
