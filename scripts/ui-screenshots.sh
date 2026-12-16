#!/usr/bin/env bash
# Capture baseline UI screenshots of Zedis across themes, window widths, font
# sizes, and core panels into docs/agents/screenshots/ (macOS only).
#
# Uses an isolated temporary ZEDIS_CONFIG_DIR so the user's running Zedis
# profile and OS keychain are never touched, and connects read-only to the
# target Redis server.
#
# Usage:
#   scripts/ui-screenshots.sh
#
# Environment overrides:
#   SKIP_BUILD=1                          Skip `cargo build --bin zedis`
#   ZEDIS_BIN=/path/to/zedis              Override the zedis debug binary path
#   ZEDIS_SCREENSHOT_REDIS_URL=redis://127.0.0.1:6379
#   ZEDIS_SCREENSHOT_KEY=<key>            Sample key to open in the editor
#   ZEDIS_SCREENSHOT_OUT_DIR=docs/agents/screenshots
#   ZEDIS_SCREENSHOT_SETTLE_SECS=1.5      Post-navigation render settle delay
#   ZEDIS_SCREENSHOT_SCAN_TIMEOUT=20      Seconds to wait for initial SCAN

set -euo pipefail

if [ "$(uname -s)" != "Darwin" ]; then
  echo "error: scripts/ui-screenshots.sh requires macOS (osascript + screencapture)" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

REDIS_URL="${ZEDIS_SCREENSHOT_REDIS_URL:-redis://127.0.0.1:6379}"
WRITABLE_PORT="${ZEDIS_SCREENSHOT_WRITABLE_PORT:-46379}"
OUT_DIR="${ZEDIS_SCREENSHOT_OUT_DIR:-docs/agents/screenshots}"
SETTLE_SECS="${ZEDIS_SCREENSHOT_SETTLE_SECS:-1.5}"
SCAN_TIMEOUT="${ZEDIS_SCREENSHOT_SCAN_TIMEOUT:-20}"
SKIP_BUILD="${SKIP_BUILD:-0}"

get_mouse_pos() {
  python3 - <<'PY' 2>/dev/null || true
import ctypes
cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
class CGPoint(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]
cg.CGEventCreate.argtypes = [ctypes.c_void_p]
cg.CGEventCreate.restype = ctypes.c_void_p
cg.CGEventGetLocation.argtypes = [ctypes.c_void_p]
cg.CGEventGetLocation.restype = CGPoint
cg.CFRelease.argtypes = [ctypes.c_void_p]
ev = cg.CGEventCreate(None)
if ev:
    pt = cg.CGEventGetLocation(ev)
    cg.CFRelease(ev)
    print(f"{pt.x:.1f} {pt.y:.1f}")
PY
}

move_mouse_cursor() {
  local mx="$1"
  local my="$2"
  python3 - "$mx" "$my" <<'PY' 2>/dev/null || true
import ctypes, sys
x, y = float(sys.argv[1]), float(sys.argv[2])
cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
class CGPoint(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double)]
cg.CGWarpMouseCursorPosition.argtypes = [CGPoint]
cg.CGWarpMouseCursorPosition.restype = ctypes.c_int32
cg.CGEventCreateMouseEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, CGPoint, ctypes.c_uint32]
cg.CGEventCreateMouseEvent.restype = ctypes.c_void_p
cg.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]
cg.CFRelease.argtypes = [ctypes.c_void_p]
pt = CGPoint(x, y)
cg.CGWarpMouseCursorPosition(pt)
ev = cg.CGEventCreateMouseEvent(None, 5, pt, 0)
if ev:
    cg.CGEventPost(0, ev)
    cg.CFRelease(ev)
PY
}

park_mouse_cursor() {
  # Park above the Zedis window (origin=(80,60)) and away from screen Hot Corners.
  move_mouse_cursor 120 36
}

SAVED_MOUSE_POS="$(get_mouse_pos)"

mkdir -p "$OUT_DIR"

if [ "$SKIP_BUILD" != "1" ]; then
  echo "building zedis debug binary..."
  cargo build --bin zedis
fi

if [ -n "${ZEDIS_BIN:-}" ]; then
  BIN="$ZEDIS_BIN"
else
  TARGET_DIR="$(cargo metadata --format-version=1 --no-deps 2>/dev/null \
    | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
  BIN="${TARGET_DIR:-$REPO_ROOT/target}/debug/zedis"
fi

if [ ! -x "$BIN" ]; then
  echo "error: zedis binary not found or not executable at $BIN" >&2
  exit 1
fi

# Parse ZEDIS_SCREENSHOT_REDIS_URL safely without leaking credentials into logs.
PARSED_URL="$(python3 - "$REDIS_URL" <<'PY'
import sys
from urllib.parse import urlparse

raw = sys.argv[1].strip()
if "://" not in raw:
    raw = "redis://" + raw
u = urlparse(raw)
scheme = (u.scheme or "redis").lower()
if scheme not in ("redis", "rediss", "valkey", "valkeys"):
    raise SystemExit(f"unsupported Redis URL scheme: {scheme}")
host = u.hostname or "127.0.0.1"
port = u.port or 6379
tls = "true" if scheme in ("rediss", "valkeys") else "false"
path_db = u.path.lstrip("/").split("/")[0] if u.path else ""
db = int(path_db) if path_db.isdigit() else 0
user = u.username or ""
password = u.password or ""
print(f"{host}\t{port}\t{db}\t{tls}\t{user}\t{password}")
PY
)"

IFS=$'\t' read -r REDIS_HOST REDIS_PORT REDIS_DB REDIS_TLS REDIS_USER REDIS_PASS <<< "$PARSED_URL"
TARGET_HOST="$REDIS_HOST"
TARGET_PORT="$REDIS_PORT"
TARGET_DB="$REDIS_DB"
TARGET_TLS="$REDIS_TLS"
TARGET_USER="$REDIS_USER"
TARGET_PASS="$REDIS_PASS"
TARGET_READONLY="true"

# Discover a sample key read-only if ZEDIS_SCREENSHOT_KEY was not supplied.
SAMPLE_KEY="${ZEDIS_SCREENSHOT_KEY:-}"
if [ -z "$SAMPLE_KEY" ] && command -v redis-cli >/dev/null 2>&1 && [ "$REDIS_TLS" = "false" ]; then
  CLI_ARGS=(-h "$REDIS_HOST" -p "$REDIS_PORT" -n "$REDIS_DB")
  if [ -n "$REDIS_USER" ]; then
    CLI_ARGS+=(--user "$REDIS_USER")
  fi
  if [ -n "$REDIS_PASS" ]; then
    export REDISCLI_AUTH="$REDIS_PASS"
  fi
  if [ "$(redis-cli "${CLI_ARGS[@]}" EXISTS "cart:items:slate-zinc-2961" 2>/dev/null || echo 0)" = "1" ]; then
    SAMPLE_KEY="cart:items:slate-zinc-2961"
  else
    # Pick the first hash or string key from a small read-only SCAN sample.
    CANDIDATES="$(redis-cli "${CLI_ARGS[@]}" --scan --count 50 2>/dev/null | head -n 30 || true)"
    FALLBACK_KEY=""
    while IFS= read -r k; do
      [ -z "$k" ] && continue
      if [ -z "$FALLBACK_KEY" ]; then
        FALLBACK_KEY="$k"
      fi
      ktype="$(redis-cli "${CLI_ARGS[@]}" TYPE "$k" 2>/dev/null || true)"
      if [ "$ktype" = "hash" ] || [ "$ktype" = "string" ]; then
        SAMPLE_KEY="$k"
        break
      fi
    done <<< "$CANDIDATES"
    if [ -z "$SAMPLE_KEY" ]; then
      SAMPLE_KEY="$FALLBACK_KEY"
    fi
  fi
  unset REDISCLI_AUTH || true
fi
SAMPLE_KEY="${SAMPLE_KEY:-cart:items:slate-zinc-2961}"

SCRATCH_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/zedis-ui-screenshots.XXXXXX")"
APP_PID=""
TEMP_REDIS_PID=""
ACTIVE_CONFIG_DIR=""

stop_launched_app() {
  local pid="${APP_PID:-}"
  APP_PID=""
  [ -z "$pid" ] && return 0

  if kill -0 "$pid" 2>/dev/null; then
    local cmd=""
    cmd="$(ps -p "$pid" -o command= 2>/dev/null || true)"
    # Only signal a process whose command matches the debug binary we launched.
    case "$cmd" in
      *"$BIN"*)
        kill "$pid" 2>/dev/null || true
        local i=0
        while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 20 ]; do
          sleep 0.1
          i=$((i + 1))
        done
        if kill -0 "$pid" 2>/dev/null; then
          kill -9 "$pid" 2>/dev/null || true
        fi
        wait "$pid" 2>/dev/null || true
        ;;
    esac
  fi
}

stop_temp_redis() {
  local pid="${TEMP_REDIS_PID:-}"
  TEMP_REDIS_PID=""
  [ -z "$pid" ] && return 0

  if kill -0 "$pid" 2>/dev/null; then
    local cmd=""
    cmd="$(ps -p "$pid" -o command= 2>/dev/null || true)"
    case "$cmd" in
      *redis-server*"127.0.0.1:$WRITABLE_PORT"* | *redis-server*"--port $WRITABLE_PORT"*)
        kill "$pid" 2>/dev/null || true
        local i=0
        while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 20 ]; do
          sleep 0.1
          i=$((i + 1))
        done
        if kill -0 "$pid" 2>/dev/null; then
          kill -9 "$pid" 2>/dev/null || true
        fi
        wait "$pid" 2>/dev/null || true
        ;;
    esac
  fi
}

cleanup() {
  stop_launched_app
  stop_temp_redis
  if [ -n "${SAVED_MOUSE_POS:-}" ]; then
    # shellcheck disable=SC2086
    move_mouse_cursor $SAVED_MOUSE_POS
  fi
  if [ -n "${SCRATCH_ROOT:-}" ] && [ -d "$SCRATCH_ROOT" ]; then
    rm -rf "$SCRATCH_ROOT"
  fi
}
trap cleanup EXIT INT TERM

url_encode() {
  python3 -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.argv[1], safe=""))' "$1"
}

toml_escape() {
  python3 -c 'import json, sys; print(json.dumps(sys.argv[1]))' "$1"
}

write_profile_config() {
  local cfg_dir="$1"
  local theme="$2"
  local width="$3"
  local height="$4"
  local route="$5"
  local font_rem_px="$6"
  local row_density="$7"

  mkdir -p "$cfg_dir"

  {
    echo "[[servers]]"
    echo 'id = "screenshot-target"'
    echo "name = $(toml_escape "$TARGET_HOST")"
    echo "host = $(toml_escape "$TARGET_HOST")"
    echo "port = $TARGET_PORT"
    echo "readonly = $TARGET_READONLY"
    if [ "$TARGET_TLS" = "true" ]; then
      echo "tls = true"
    fi
    if [ -n "$TARGET_USER" ]; then
      echo "username = $(toml_escape "$TARGET_USER")"
    fi
    if [ -n "$TARGET_PASS" ]; then
      echo "password = $(toml_escape "$TARGET_PASS")"
    fi
  } > "$cfg_dir/redis-servers.toml"

  {
    echo "route = $(toml_escape "$route")"
    echo 'locale = "en"'
    echo "theme = $(toml_escape "$theme")"
    echo "auto_update_check = false"
    echo "selected_server = [\"screenshot-target\", $TARGET_DB]"
    if [ -n "$font_rem_px" ]; then
      echo "font_rem_px = $font_rem_px"
    fi
    if [ -n "$row_density" ]; then
      echo "row_density = $(toml_escape "$row_density")"
    fi
    echo ""
    echo "[bounds]"
    echo "origin = { x = 80.0, y = 60.0 }"
    echo "size = { width = ${width}.0, height = ${height}.0 }"
  } > "$cfg_dir/zedis.toml"
}

start_app() {
  local profile_name="$1"
  local theme="$2"
  local width="$3"
  local height="$4"
  local route="$5"
  local font_rem_px="${6:-}"
  local row_density="${7:-}"

  stop_launched_app
  ACTIVE_CONFIG_DIR="$SCRATCH_ROOT/$profile_name"
  write_profile_config "$ACTIVE_CONFIG_DIR" "$theme" "$width" "$height" "$route" "$font_rem_px" "$row_density"

  local log_file="$ACTIVE_CONFIG_DIR/stdout.log"
  ZEDIS_CONFIG_DIR="$ACTIVE_CONFIG_DIR" RUST_LOG=debug \
    "$BIN" --route "$route" >"$log_file" 2>&1 &
  APP_PID=$!

  local cmd=""
  cmd="$(ps -p "$APP_PID" -o command= 2>/dev/null || true)"
  case "$cmd" in
    *"$BIN"*) ;;
    *)
      echo "error: launched PID $APP_PID command mismatch: $cmd" >&2
      exit 1
      ;;
  esac

  wait_for_window "$APP_PID" 1
  park_mouse_cursor
}

wait_for_window() {
  local pid="$1"
  local min_windows="${2:-1}"
  local attempts="${3:-80}"
  local i=0
  while [ "$i" -lt "$attempts" ]; do
    if ! kill -0 "$pid" 2>/dev/null; then
      echo "error: zedis (pid=$pid) exited unexpectedly" >&2
      if [ -f "$ACTIVE_CONFIG_DIR/stdout.log" ]; then
        tail -n 40 "$ACTIVE_CONFIG_DIR/stdout.log" >&2 || true
      fi
      return 1
    fi
    local count
    count="$(osascript -e "tell application \"System Events\" to tell (first process whose unix id is $pid) to count of windows" 2>/dev/null || echo 0)"
    if [ "${count:-0}" -ge "$min_windows" ]; then
      return 0
    fi
    sleep 0.25
    i=$((i + 1))
  done
  echo "error: timed out waiting for zedis window (pid=$pid, min_windows=$min_windows)" >&2
  return 1
}

wait_for_scan() {
  local log_file="$ACTIVE_CONFIG_DIR/stdout.log"
  local deadline_steps=$((SCAN_TIMEOUT * 4))
  local i=0
  while [ "$i" -lt "$deadline_steps" ]; do
    if ! kill -0 "$APP_PID" 2>/dev/null; then
      echo "error: zedis exited while waiting for SCAN" >&2
      tail -n 40 "$log_file" >&2 || true
      exit 1
    fi
    if grep -q "keys count:" "$log_file" 2>/dev/null; then
      sleep 0.6
      return 0
    fi
    sleep 0.25
    i=$((i + 1))
  done
  echo "warning: SCAN log marker not observed within ${SCAN_TIMEOUT}s; proceeding" >&2
}

send_deep_link() {
  local query="$1"
  local encoded_server
  encoded_server="$(url_encode "$TARGET_HOST")"
  local url="zedis://open?server=${encoded_server}&db=${TARGET_DB}&${query}"
  local before_count=0
  if [ -f "$ACTIVE_CONFIG_DIR/stdout.log" ]; then
    before_count="$(grep -c "opening zedis deep link" "$ACTIVE_CONFIG_DIR/stdout.log" 2>/dev/null || true)"
  fi

  ZEDIS_CONFIG_DIR="$ACTIVE_CONFIG_DIR" "$BIN" "$url" >/dev/null 2>&1

  local i=0
  while [ "$i" -lt 40 ]; do
    local after_count=0
    after_count="$(grep -c "opening zedis deep link" "$ACTIVE_CONFIG_DIR/stdout.log" 2>/dev/null || true)"
    if [ "$after_count" -gt "$before_count" ]; then
      break
    fi
    sleep 0.1
    i=$((i + 1))
  done
  sleep "$SETTLE_SECS"
}

capture_pid_window() {
  local out_name="$1"
  local out_path="$OUT_DIR/$out_name"

  osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $APP_PID) to true" >/dev/null
  park_mouse_cursor
  sleep 0.3

  local rect=""
  rect="$(osascript -e "
    tell application \"System Events\"
      tell (first process whose unix id is $APP_PID)
        tell window 1
          set p to position
          set s to size
          return ((item 1 of p) as string) & \",\" & ((item 2 of p) as string) & \",\" & ((item 1 of s) as string) & \",\" & ((item 2 of s) as string)
        end tell
      end tell
    end tell
  ")"

  if [ -z "$rect" ]; then
    echo "error: failed to read window bounds for pid=$APP_PID" >&2
    exit 1
  fi

  screencapture -x -R "$rect" "$out_path"
  if [ ! -s "$out_path" ]; then
    echo "error: capture failed or empty at $out_path (check Screen Recording permission)" >&2
    exit 1
  fi
  echo "captured: $out_path ($rect)"
}

ENCODED_KEY="$(url_encode "$SAMPLE_KEY")"

echo "=== Profile 1: Dark 1200x750 ==="
start_app "dark-default" "dark" 1200 750 "home"
sleep "$SETTLE_SECS"
capture_pid_window "servers_dark.png"

send_deep_link "view=editor"
wait_for_scan
capture_pid_window "editor_empty_dark.png"

send_deep_link "key=${ENCODED_KEY}"
sleep 0.5
capture_pid_window "editor_dark.png"

# Command Palette (Cmd+K) over the editor view.
osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $APP_PID) to true" >/dev/null
sleep 0.2
if osascript -e "tell application \"System Events\" to keystroke \"k\" using command down" 2>/dev/null; then
  sleep 0.6
  capture_pid_window "command_palette_dark.png"
  osascript -e "tell application \"System Events\" to key code 53" 2>/dev/null || true
  sleep 0.3
fi

send_deep_link "view=metrics"
capture_pid_window "metrics_dark.png"

send_deep_link "view=clients"
capture_pid_window "clients_dark.png"

send_deep_link "view=memoryanalysis"
capture_pid_window "memory_dark.png"

send_deep_link "view=slowlog"
capture_pid_window "slowlog_dark.png"

send_deep_link "view=config"
capture_pid_window "config_editor_dark.png"

send_deep_link "view=serverinfo"
capture_pid_window "server_info_dark.png"

# Settings secondary window (Cmd+,).
if osascript -e "tell application \"System Events\" to keystroke \",\" using command down" 2>/dev/null; then
  if wait_for_window "$APP_PID" 2 16 2>/dev/null; then
    sleep 0.6
    capture_pid_window "settings_dark.png"
  fi
fi

echo "=== Profile 2: Light 1200x750 ==="
start_app "light-default" "light" 1200 750 "home"
sleep "$SETTLE_SECS"
capture_pid_window "servers_light.png"

send_deep_link "view=editor"
wait_for_scan
send_deep_link "key=${ENCODED_KEY}"
sleep 0.5
capture_pid_window "editor_light.png"

echo "=== Profile 3: Min width 960x600 (Dark) ==="
start_app "dark-min-width" "dark" 960 600 "editor"
wait_for_scan
send_deep_link "key=${ENCODED_KEY}"
sleep 0.5
capture_pid_window "min_width_960.png"

echo "=== Profile 4: Enlarged UI font 20px (Dark) ==="
start_app "dark-font-20" "dark" 1200 750 "editor" "20.0"
wait_for_scan
send_deep_link "key=${ENCODED_KEY}"
sleep 0.5
capture_pid_window "enlarged_font_rem_20.png"

echo "=== Profile 5: Compact row density (Dark) ==="
start_app "dark-compact" "dark" 1200 750 "editor" "" "compact"
wait_for_scan
send_deep_link "key=${ENCODED_KEY}"
sleep 0.5
capture_pid_window "editor_compact_dark.png"

echo "=== Profile 6: Writable controls via ephemeral Redis on 127.0.0.1:${WRITABLE_PORT} (Dark) ==="
if ! command -v redis-server >/dev/null 2>&1 || ! command -v redis-cli >/dev/null 2>&1; then
  echo "error: redis-server and redis-cli are required for writable screenshots" >&2
  exit 1
fi
if lsof -iTCP:"$WRITABLE_PORT" -sTCP:LISTEN >/dev/null 2>&1; then
  echo "error: port $WRITABLE_PORT is already in use; refusing to launch ephemeral redis-server" >&2
  exit 1
fi

mkdir -p "$SCRATCH_ROOT/redis-writable"
redis-server \
  --bind 127.0.0.1 \
  --port "$WRITABLE_PORT" \
  --save "" \
  --appendonly no \
  --dir "$SCRATCH_ROOT/redis-writable" \
  --daemonize no \
  >"$SCRATCH_ROOT/redis-writable/redis.log" 2>&1 &
TEMP_REDIS_PID=$!

i=0
while [ "$i" -lt 40 ]; do
  if [ "$(redis-cli -h 127.0.0.1 -p "$WRITABLE_PORT" PING 2>/dev/null || true)" = "PONG" ]; then
    break
  fi
  sleep 0.1
  i=$((i + 1))
done
if [ "$(redis-cli -h 127.0.0.1 -p "$WRITABLE_PORT" PING 2>/dev/null || true)" != "PONG" ]; then
  echo "error: ephemeral redis-server failed to respond on 127.0.0.1:$WRITABLE_PORT" >&2
  exit 1
fi

redis-cli -h 127.0.0.1 -p "$WRITABLE_PORT" HSET cart:items:slate-coral-4875 setting:99361 '{"sku":"SKU-54219","qty":8,"price":706.66}' >/dev/null
redis-cli -h 127.0.0.1 -p "$WRITABLE_PORT" HSET cart:items:slate-frost-5501 setting:99361 '{"city":"Chicago","loc":[-87.63,41.88]}' >/dev/null
redis-cli -h 127.0.0.1 -p "$WRITABLE_PORT" HSET cart:items:slate-zinc-2961 \
  setting:99361 '{"sku":"SKU-54219","qty":8,"price":706.66}' \
  setting:99362 '{"city":"Chicago","loc":[-87.63,41.88]}' \
  setting:99363 '{"event":"purchase","ts":1715387881,"ok":true}' >/dev/null
redis-cli -h 127.0.0.1 -p "$WRITABLE_PORT" SET mixed:alpha '{"ok":true}' >/dev/null
redis-cli -h 127.0.0.1 -p "$WRITABLE_PORT" HSET mixed:beta field1 value1 >/dev/null
redis-cli -h 127.0.0.1 -p "$WRITABLE_PORT" ZADD mixed:gamma 100 member1 >/dev/null
redis-cli -h 127.0.0.1 -p "$WRITABLE_PORT" SET session:token "tok_live_demo" >/dev/null

TARGET_HOST="127.0.0.1"
TARGET_PORT="$WRITABLE_PORT"
TARGET_DB=0
TARGET_TLS="false"
TARGET_USER=""
TARGET_PASS=""
TARGET_READONLY="false"

start_app "dark-writable" "dark" 1200 750 "editor"
wait_for_scan
capture_pid_window "editor_empty_writable_dark.png"

send_deep_link "key=$(url_encode "cart:items:slate-zinc-2961")"
sleep 0.5
capture_pid_window "editor_writable_dark.png"

stop_launched_app
stop_temp_redis
echo "all screenshots refreshed in $OUT_DIR"
