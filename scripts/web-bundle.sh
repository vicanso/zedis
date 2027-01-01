#!/usr/bin/env bash
# The browser bundle (ADR 9): the kit's icons, locales, fonts, and command
# metadata copied beside the page, then the wasm built by wasm-pack into
# zedis-web/www/wasm — the directory the bridge serves with `make web-serve`.
#
#   scripts/web-bundle.sh            the iteration build: `--profile web`, the
#                                    name section kept for readable panics, no
#                                    wasm-opt, un-fingerprinted names + `{}` manifest
#   scripts/web-bundle.sh --release  the shipped form, `make release`'s
#                                    counterpart: `--profile web-release` (fat
#                                    LTO, one codegen unit, opt-level = "z",
#                                    stripped, remapped paths), `wasm-opt -Oz`,
#                                    Merkle physical fingerprinting +
#                                    `asset-manifest.json`, gzip -9 + brotli -q 11
#
# Runs from zedis-web/ so `.cargo/config.toml` clears parent rustflags; builds
# on the root stable toolchain (`web-threads` is disabled in `Cargo.toml`).
set -euo pipefail
cd "$(dirname "$0")/.."

mode=dev
case "${1:-}" in
  "") ;;
  --release) mode=release ;;
  *)
    echo "usage: $0 [--release]" >&2
    exit 2
    ;;
esac

# Checked before the build, not after it: a release bundle without the
# optimizer or compressor is a different artifact, and finding that out after
# a fat-LTO build is the expensive way.
for cmd in python3 gzip; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "$cmd is required" >&2
    exit 1
  fi
done
if [ "$mode" = release ]; then
  if ! command -v wasm-opt >/dev/null 2>&1; then
    echo "wasm-opt is required for --release: brew install binaryen, or cargo install wasm-opt" >&2
    exit 1
  fi
  if ! command -v brotli >/dev/null 2>&1; then
    echo "brotli is required for --release: brew install brotli (apt install brotli)" >&2
    exit 1
  fi
fi

# Clean generated bundle directories before rebuilding so stale hashed assets
# or precompressed twins never accumulate and get embedded by RustEmbed.
rm -rf zedis-web/www/wasm zedis-web/www/assets zedis-web/www/locales zedis-web/www/kit.*
rm -f zedis-web/www/fonts/*.ttf zedis-web/www/fonts/*.ttf.gz zedis-web/www/fonts/*.ttf.br
mkdir -p \
  zedis-web/www/wasm \
  zedis-web/www/assets/icons \
  zedis-web/www/assets/config_docs \
  zedis-web/www/locales \
  zedis-web/www/fonts

# The kit's icons are fetched on demand from `{endpoint}/assets/icons/<name>.svg`,
# not embedded. Dev builds serve them directly at `/assets/icons/…`; `--release`
# moves the directory under `kit.<12-hex>/assets/icons/` and records `"assets/icons"`
# in `wasm/asset-manifest.json` so icon URLs are immutably cached.
kit_manifest=$(cargo metadata --format-version 1 2>/dev/null \
  | python3 -c 'import json,sys; m=json.load(sys.stdin); print(next(p["manifest_path"] for p in m["packages"] if p["name"]=="gpui-kit-assets"))')
kit_dir=$(dirname "$kit_manifest")
cp "$kit_dir"/assets/icons/*.svg zedis-web/www/assets/icons/
echo "icons: $(ls zedis-web/www/assets/icons | wc -l | tr -d ' ') from $kit_dir"

# The tab icon and loading chrome mark. Declared with relative `./assets/…`
# paths so they follow `--base-path` deployments without touching site root.
cp assets/icon.png zedis-web/www/assets/icon.png
cp assets/icon-light.png zedis-web/www/assets/icon-light.png

profile=web
if [ "$mode" = release ]; then
  profile=web-release
fi

(
  cd zedis-web
  if [ "$mode" = release ]; then
    repo_root=$(cd .. && pwd)
    repo_root_real=$(cd .. && pwd -P)
    target_dir_raw=$(cargo metadata --format-version 1 --no-deps 2>/dev/null \
      | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
    target_dir_real=$(python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$target_dir_raw")
    cargo_home="${CARGO_HOME:-$HOME/.cargo}"
    cargo_home_real=$(python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$cargo_home")
    sysroot=$(rustc --print sysroot)
    # rustc evaluates --remap-path-prefix in reverse order, so put broader prefixes before narrower ones.
    remap_flags="--remap-path-prefix=${repo_root}=."
    if [ "$repo_root_real" != "$repo_root" ]; then
      remap_flags="${remap_flags} --remap-path-prefix=${repo_root_real}=."
    fi
    remap_flags="${remap_flags} --remap-path-prefix=${target_dir_raw}=/target"
    if [ "$target_dir_real" != "$target_dir_raw" ]; then
      remap_flags="${remap_flags} --remap-path-prefix=${target_dir_real}=/target"
    fi
    remap_flags="${remap_flags} --remap-path-prefix=${cargo_home}=/cargo-home --remap-path-prefix=${cargo_home}/targets=/target --remap-path-prefix=${cargo_home}/registry/src=/cargo --remap-path-prefix=${cargo_home}/git/checkouts=/cargo-git"
    if [ "$cargo_home_real" != "$cargo_home" ]; then
      remap_flags="${remap_flags} --remap-path-prefix=${cargo_home_real}=/cargo-home --remap-path-prefix=${cargo_home_real}/targets=/target --remap-path-prefix=${cargo_home_real}/registry/src=/cargo --remap-path-prefix=${cargo_home_real}/git/checkouts=/cargo-git"
    fi
    remap_flags="${remap_flags} --remap-path-prefix=${sysroot}/lib/rustlib/src/rust=/rustc"
    RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }${remap_flags}" \
      wasm-pack build . --target web --profile "$profile" --no-opt --out-dir www/wasm --out-name zedis_web
  else
    wasm-pack build . --target web --profile "$profile" --no-opt --out-dir www/wasm --out-name zedis_web
  fi
)

# Remove npm-consumer files that wasm-pack generates alongside the browser ES module.
rm -f zedis-web/www/wasm/*.d.ts zedis-web/www/wasm/package.json zedis-web/www/wasm/.gitignore

wasm=zedis-web/www/wasm/zedis_web_bg.wasm
js=zedis-web/www/wasm/zedis_web.js
size() { wc -c < "$1" | tr -d ' '; }
mib() { awk -v b="$1" 'BEGIN { printf "%.2f MiB", b / 1048576 }'; }

if [ "$mode" = release ]; then
  before=$(size "$wasm")
  features=(
    --enable-bulk-memory
    --enable-mutable-globals
    --enable-sign-ext
    --enable-nontrapping-float-to-int
    --enable-multivalue
    --enable-reference-types
    --enable-simd
    --enable-threads
  )
  wasm-opt -Oz --converge --strip-debug --strip-producers "${features[@]}" -o "$wasm.opt" "$wasm"
  mv "$wasm.opt" "$wasm"
  echo "wasm-opt -Oz: $(mib "$before") -> $(mib "$(size "$wasm")")"
fi

raw_wasm_bytes=$(size "$wasm")
python3 - "$js" "$raw_wasm_bytes" <<'PY'
import pathlib, sys

js_path = pathlib.Path(sys.argv[1])
raw_bytes = int(sys.argv[2])
text = js_path.read_text(encoding="utf-8")
prefix = '/* @ts-self-types="./zedis_web.d.ts" */\n'
if text.startswith(prefix):
    text = text[len(prefix):]
    if text.startswith("\n"):
        text = text[1:]
if not text.endswith("\n"):
    text += "\n"
text += f"\nexport const WASM_RAW_BYTES = {raw_bytes};\n"
js_path.write_text(text, encoding="utf-8")
PY

if [ "$mode" = release ]; then
  manifest_values=$(python3 - <<'PY'
import hashlib, json, pathlib, shutil

www = pathlib.Path("zedis-web/www")
manifest = {}

def sha12(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()[:12]

def copy_fingerprinted(src: pathlib.Path, rel_dir: str, stem: str, ext: str) -> str:
    data = src.read_bytes()
    h = sha12(data)
    rel_finger = f"{rel_dir}/{stem}.{h}.{ext}"
    dst = www / rel_finger
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_bytes(data)
    return rel_finger

# 1. Fingerprint zedis_web_bg.wasm first (Merkle bottom-up order).
wasm_orig = www / "wasm/zedis_web_bg.wasm"
wasm_bytes = wasm_orig.read_bytes()
w_hash = sha12(wasm_bytes)
wasm_rel = f"wasm/zedis_web_bg.{w_hash}.wasm"
wasm_finger = www / wasm_rel
wasm_orig.rename(wasm_finger)
manifest["wasm/zedis_web_bg.wasm"] = wasm_rel

# 2. Rewrite default wasm reference inside zedis_web.js, then fingerprint JS.
js_orig = www / "wasm/zedis_web.js"
js_text = js_orig.read_text(encoding="utf-8")
needle = "'zedis_web_bg.wasm'"
if needle not in js_text:
    raise SystemExit(f"expected {needle} inside {js_orig}")
js_rewritten = js_text.replace(needle, f"'zedis_web_bg.{w_hash}.wasm'").encode("utf-8")
j_hash = sha12(js_rewritten)
js_rel = f"wasm/zedis_web.{j_hash}.js"
(www / js_rel).write_bytes(js_rewritten)
js_orig.unlink()
manifest["wasm/zedis_web.js"] = js_rel

# 3. Fingerprint fonts, locales, commands.json, and config_docs/*.json.
manifest["fonts/IBMPlexSans.ttf"] = copy_fingerprinted(
    pathlib.Path("zedis-web/fonts/IBMPlexSans.ttf"), "fonts", "IBMPlexSans", "ttf"
)
for font in sorted(pathlib.Path("assets/fonts").glob("JetBrainsMono-*.ttf")):
    manifest[f"fonts/{font.name}"] = copy_fingerprinted(font, "fonts", font.stem, "ttf")

for loc in sorted(pathlib.Path("locales").glob("*.toml")):
    manifest[f"locales/{loc.name}"] = copy_fingerprinted(loc, "locales", loc.stem, "toml")

commands_src = pathlib.Path("assets/commands.json")
manifest["assets/commands.json"] = copy_fingerprinted(commands_src, "assets", "commands", "json")

for doc in sorted(pathlib.Path("assets/config_docs").glob("*.json")):
    manifest[f"assets/config_docs/{doc.name}"] = copy_fingerprinted(
        doc, "assets/config_docs", doc.stem, "json"
    )

# 4. Fingerprint the kit icons directory as a single tree prefix (`kit.<12-hex>`)
# so gpui-kit's `{endpoint}/assets/icons/<name>.svg` URLs are immutably cached
# without bloating asset-manifest.json or RustEmbed with 1,830 manifest entries.
icons_src = www / "assets/icons"
svg_files = sorted(icons_src.glob("*.svg"), key=lambda p: p.name)
if not svg_files:
    raise SystemExit(f"expected kit icons inside {icons_src}")
icons_digest = hashlib.sha256()
for svg in svg_files:
    data = svg.read_bytes()
    icons_digest.update(svg.name.encode("utf-8") + b"\0")
    icons_digest.update(len(data).to_bytes(8, "big") + data)
icons_prefix = f"kit.{icons_digest.hexdigest()[:12]}"
icons_dst = www / icons_prefix / "assets"
icons_dst.mkdir(parents=True, exist_ok=True)
shutil.move(str(icons_src), str(icons_dst / "icons"))
manifest["assets/icons"] = icons_prefix

manifest_path = www / "wasm/asset-manifest.json"
manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")

for v in manifest.values():
    if (www / v).is_file():
        print(v)
PY
  )

  while IFS= read -r rel; do
    [ -n "$rel" ] || continue
    asset="zedis-web/www/$rel"
    gzip -9 -k -f "$asset"
    brotli -q 11 -k -f "$asset"
  done <<< "$manifest_values"

  finger_wasm=$(python3 -c 'import json; print(json.load(open("zedis-web/www/wasm/asset-manifest.json"))["wasm/zedis_web_bg.wasm"])')
  finger_wasm_path="zedis-web/www/$finger_wasm"
  echo "wasm ($mode): $(mib "$(size "$finger_wasm_path")") raw -> $(mib "$(size "$finger_wasm_path.gz")") gzip, $(mib "$(size "$finger_wasm_path.br")") brotli ($finger_wasm)"
else
  cp zedis-web/fonts/IBMPlexSans.ttf zedis-web/www/fonts/IBMPlexSans.ttf
  cp assets/fonts/JetBrainsMono-*.ttf zedis-web/www/fonts/
  cp locales/*.toml zedis-web/www/locales/
  cp assets/commands.json zedis-web/www/assets/commands.json
  cp assets/config_docs/*.json zedis-web/www/assets/config_docs/
  printf '{}\n' > zedis-web/www/wasm/asset-manifest.json
  gzip -1 -k -f "$wasm"
  echo "wasm ($mode): $(mib "$(size "$wasm")") raw -> $(mib "$(size "$wasm.gz")") gzip -1"
fi

# No step edits `index.html`: the bridge fills in the page's asset map as it
# serves it (`static_files::with_asset_map`), and static hosts fall back to
# `wasm/asset-manifest.json`.
