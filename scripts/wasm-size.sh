#!/usr/bin/env bash
# Gate for the release web bundle: checks that `wasm/asset-manifest.json`
# lists fingerprinted `.wasm` / `.js` entries, that no un-fingerprinted wasm/js
# artifacts remain, that host source paths were stripped, and that `.wasm.br`
# stays within budget.
set -euo pipefail
cd "$(dirname "$0")/.."

www="zedis-web/www"
manifest="$www/wasm/asset-manifest.json"
max_br_bytes="${MAX_WASM_BR_BYTES:-10485760}"

if [ ! -f "$manifest" ]; then
  echo "missing $manifest: run scripts/web-bundle.sh --release first" >&2
  exit 1
fi

for stale in \
  "$www/wasm/zedis_web_bg.wasm" \
  "$www/wasm/zedis_web.js" \
  "$www/wasm/zedis_web.d.ts" \
  "$www/wasm/zedis_web_bg.wasm.d.ts" \
  "$www/wasm/package.json"
do
  if [ -e "$stale" ]; then
    echo "unexpected un-fingerprinted/npm artifact remains: $stale" >&2
    exit 1
  fi
done

repo_root="$(pwd)"
python3 - "$www" "$manifest" "$repo_root" "$max_br_bytes" <<'PY'
import json, pathlib, re, sys

www = pathlib.Path(sys.argv[1])
manifest_path = pathlib.Path(sys.argv[2])
repo_root = sys.argv[3].encode("utf-8")
max_br_bytes = int(sys.argv[4])

manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
wasm_rel = manifest.get("wasm/zedis_web_bg.wasm")
js_rel = manifest.get("wasm/zedis_web.js")

if not wasm_rel or not re.fullmatch(r"wasm/zedis_web_bg\.[0-9a-f]{12}\.wasm", wasm_rel):
    raise SystemExit(f"invalid or un-fingerprinted wasm entry in {manifest_path}: {wasm_rel!r}")
if not js_rel or not re.fullmatch(r"wasm/zedis_web\.[0-9a-f]{12}\.js", js_rel):
    raise SystemExit(f"invalid or un-fingerprinted js entry in {manifest_path}: {js_rel!r}")

for key, rel in sorted(manifest.items()):
    asset = www / rel
    gz = www / f"{rel}.gz"
    br = www / f"{rel}.br"
    for p in (asset, gz, br):
        if not p.is_file():
            raise SystemExit(f"missing artifact for {key}: {p}")

wasm_path = www / wasm_rel
wasm_bytes = wasm_path.read_bytes()
if repo_root in wasm_bytes:
    raise SystemExit(f"host repository path leaked into {wasm_path}")

raw_size = len(wasm_bytes)
gz_size = (www / f"{wasm_rel}.gz").stat().st_size
br_size = (www / f"{wasm_rel}.br").stat().st_size
mib = lambda b: f"{b / 1048576:.2f} MiB"

print(f"wasm manifest ok: {wasm_rel} + {js_rel}")
print(f"  raw:    {raw_size} bytes ({mib(raw_size)})")
print(f"  gzip:   {gz_size} bytes ({mib(gz_size)})")
print(f"  brotli: {br_size} bytes ({mib(br_size)}) [limit {mib(max_br_bytes)}]")

if br_size > max_br_bytes:
    raise SystemExit(f"{wasm_rel}.br ({br_size} bytes) exceeds limit ({max_br_bytes} bytes)")
PY
