#!/bin/bash
set -euo pipefail

# Build an air-gapped deployment archive for Zedis Web (`zedis-bridge` +
# compose / systemd / Helm manifests, optional binary & container image
# tarballs, SHA256SUMS, and generated INSTALL-OFFLINE.md).

CALLER_PWD="$(pwd)"
cd "$(dirname "$0")/.."

absolutize_caller_path() {
  case "$1" in
    "") printf '%s\n' "" ;;
    /*) printf '%s\n' "$1" ;;
    *) printf '%s/%s\n' "$CALLER_PWD" "$1" ;;
  esac
}

VERSION=""
ARCH="$(uname -m)"
OUTPUT_DIR=""
BINARY_TAR=""
IMAGE_TAR=""
IMAGE_REF=""
SKIP_BUILD=0
MANIFEST_ONLY=0

usage() {
  cat <<'EOF'
Usage: scripts/web-offline-bundle.sh [OPTIONS]

Build an air-gapped deployment archive:
  <output-dir>/zedis-web-offline-<version>-<arch>.tar.gz (+ .sha256)

Contents:
  deploy/compose/        Docker Compose stack and .env.example
  deploy/systemd/        Hardened systemd unit and environment template
  deploy/helm/zedis-web/ Kubernetes Helm v3 chart
  bin/                   zedis-web binary tarball (unless --manifest-only)
  images/                Saved container image tarball (when --image-tar is given)
  INSTALL-OFFLINE.md     Air-gapped installation and registry push guide
  SHA256SUMS             SHA-256 checksums for all bundled files

Options:
  --version <ver>        Override version (default: workspace version in Cargo.toml)
  --arch <arch>          Override archive arch suffix (default: uname -m)
  --output-dir <dir>     Destination directory (default: <target-dir>/web-offline)
  --binary-tar <path>    Bundle an existing zedis-web binary tarball (skips build)
  --image-tar <path>     Bundle a saved container image tarball (e.g. docker save)
  --image-ref <ref>      Image reference shown in INSTALL-OFFLINE.md
  --skip-build           Do not run scripts/web-dist.sh (uses --binary-tar or
                         existing matching web-dist tarball if present)
  --manifest-only        Package deploy/, INSTALL-OFFLINE.md, and SHA256SUMS only
                         without building or bundling binary/image tarballs
  -h, --help             Show this help message and exit
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    -h | --help)
      usage
      exit 0
      ;;
    --version)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      VERSION="$2"
      shift 2
      ;;
    --arch)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      ARCH="$2"
      shift 2
      ;;
    --output-dir)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      OUTPUT_DIR="$2"
      shift 2
      ;;
    --binary-tar)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      BINARY_TAR="$2"
      shift 2
      ;;
    --image-tar)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      IMAGE_TAR="$2"
      shift 2
      ;;
    --image-ref)
      [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
      IMAGE_REF="$2"
      shift 2
      ;;
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    --manifest-only)
      MANIFEST_ONLY=1
      SKIP_BUILD=1
      shift
      ;;
    *)
      echo "unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [ -z "$VERSION" ]; then
  VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)"
fi
[ -n "$VERSION" ] || { echo "failed to resolve version from Cargo.toml" >&2; exit 1; }

if [ -z "$IMAGE_REF" ]; then
  IMAGE_REF="vicanso/zedis-web:${VERSION}"
fi

resolve_target_dir() {
  if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    printf '%s\n' "$CARGO_TARGET_DIR"
    return
  fi
  if command -v cargo >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
    if td="$(cargo metadata --format-version 1 --no-deps 2>/dev/null \
      | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' 2>/dev/null)"; then
      printf '%s\n' "$td"
      return
    fi
  fi
  printf '%s\n' "$(pwd)/target"
}

TARGET_DIR="$(resolve_target_dir)"
if [ -z "$OUTPUT_DIR" ]; then
  OUTPUT_DIR="$TARGET_DIR/web-offline"
else
  OUTPUT_DIR="$(absolutize_caller_path "$OUTPUT_DIR")"
fi
BINARY_TAR="$(absolutize_caller_path "$BINARY_TAR")"
IMAGE_TAR="$(absolutize_caller_path "$IMAGE_TAR")"

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1"
  else
    shasum -a 256 "$1"
  fi
}

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

BUNDLE_NAME="zedis-web-offline-${VERSION}-${ARCH}"
STAGE="$WORK_DIR/$BUNDLE_NAME"
mkdir -p "$STAGE/deploy"

cp -R deploy/compose "$STAGE/deploy/compose"
cp -R deploy/systemd "$STAGE/deploy/systemd"
cp -R deploy/helm "$STAGE/deploy/helm"
find "$STAGE/deploy" -name '.DS_Store' -delete

BUNDLED_BIN=""
BUNDLED_IMG=""

if [ "$MANIFEST_ONLY" -eq 0 ]; then
  if [ -z "$BINARY_TAR" ] && [ "$SKIP_BUILD" -eq 0 ]; then
    echo "==> building web distribution via scripts/web-dist.sh"
    scripts/web-dist.sh
  fi

  if [ -z "$BINARY_TAR" ] && [ -d "$TARGET_DIR/web-dist" ]; then
    for candidate in "$TARGET_DIR/web-dist/zedis-web-${VERSION}-"*.tar.gz; do
      if [ -f "$candidate" ]; then
        BINARY_TAR="$candidate"
        break
      fi
    done
  fi

  if [ -n "$BINARY_TAR" ]; then
    [ -f "$BINARY_TAR" ] || { echo "binary tarball not found: $BINARY_TAR" >&2; exit 1; }
    mkdir -p "$STAGE/bin"
    BUNDLED_BIN="$(basename "$BINARY_TAR")"
    cp "$BINARY_TAR" "$STAGE/bin/$BUNDLED_BIN"
  fi

  if [ -n "$IMAGE_TAR" ]; then
    [ -f "$IMAGE_TAR" ] || { echo "image tarball not found: $IMAGE_TAR" >&2; exit 1; }
    mkdir -p "$STAGE/images"
    BUNDLED_IMG="$(basename "$IMAGE_TAR")"
    cp "$IMAGE_TAR" "$STAGE/images/$BUNDLED_IMG"
  fi
fi

BIN_NOTE="${BUNDLED_BIN:-<build on target host with make web-dist or pass --binary-tar>}"
IMG_NOTE="${BUNDLED_IMG:-<save online with: docker pull ${IMAGE_REF} && docker save -o zedis-web-${VERSION}.tar ${IMAGE_REF}>}"

cat > "$STAGE/INSTALL-OFFLINE.md" <<EOF
# Zedis Web ${VERSION} (${ARCH}) — Air-Gapped Installation Guide

## 1. Verify archive integrity

\`\`\`sh
# Linux
sha256sum -c SHA256SUMS
# macOS
shasum -a 256 -c SHA256SUMS
\`\`\`

## 2. Load container image into an air-gapped host or private registry

Image archive: \`images/${IMG_NOTE}\`

\`\`\`sh
# Load on each Docker host (or once before pushing to an internal registry)
docker load -i images/${BUNDLED_IMG:-zedis-web-${VERSION}.tar}

# Optional: re-tag and push to your internal registry
docker tag ${IMAGE_REF} registry.internal/zedis/zedis-web:${VERSION}
docker push registry.internal/zedis/zedis-web:${VERSION}
\`\`\`

## 3. Deploy with Docker Compose

\`\`\`sh
cd deploy/compose
cp .env.example .env
# Edit .env: set POSTGRES_PASSWORD and point ZEDIS_IMAGE to your internal registry tag.
# When scaling replicas, share one /data/master.key across every replica.
docker compose up -d
docker compose logs zedis-web | grep "setup token"
\`\`\`

## 4. Deploy on Kubernetes with Helm v3

\`\`\`sh
# Single-node PVC mode
helm upgrade --install zedis-web ./deploy/helm/zedis-web \\
  --namespace zedis --create-namespace \\
  --set image.repository=registry.internal/zedis/zedis-web \\
  --set image.tag=${VERSION}

# Multi-replica HA mode (PostgreSQL/MySQL/Redis store + shared master.key)
MASTER_KEY="\$(openssl rand -base64 32)"
helm upgrade --install zedis-web ./deploy/helm/zedis-web \\
  --namespace zedis --create-namespace \\
  --set replicaCount=2 \\
  --set persistence.enabled=false \\
  --set image.repository=registry.internal/zedis/zedis-web \\
  --set image.tag=${VERSION} \\
  --set store.url="postgres://zedis:PASSWORD@pg.internal:5432/zedis?sslmode=require" \\
  --set masterKey.value="\$MASTER_KEY"
\`\`\`

## 5. Deploy binary directly with systemd (Linux)

Binary archive: \`bin/${BIN_NOTE}\`

\`\`\`sh
tar -xzf bin/${BUNDLED_BIN:-zedis-web-${VERSION}-x86_64-unknown-linux-gnu.tar.gz}
sudo install -m 0755 zedis-web-${VERSION}-*/zedis-bridge /usr/local/bin/zedis-bridge
sudo useradd --system --home-dir /var/lib/zedis-bridge --shell /usr/sbin/nologin zedis
sudo install -d -o zedis -g zedis -m 0700 /var/lib/zedis-bridge
sudo install -d -o root -g zedis -m 0750 /etc/zedis-bridge
sudo install -m 0644 deploy/systemd/zedis-bridge.service /etc/systemd/system/zedis-bridge.service
sudo install -o root -g zedis -m 0640 deploy/systemd/zedis-bridge.env.example /etc/zedis-bridge/zedis-bridge.env
sudo systemctl daemon-reload
sudo systemctl enable --now zedis-bridge
sudo journalctl -u zedis-bridge -n 50 --no-pager
\`\`\`
EOF

(
  cd "$STAGE"
  : > SHA256SUMS
  while IFS= read -r rel; do
    [ -n "$rel" ] || continue
    sha256_file "$rel" >> SHA256SUMS
  done < <(find . -type f ! -name 'SHA256SUMS' | sed 's|^\./||' | LC_ALL=C sort)
)

mkdir -p "$OUTPUT_DIR"
ARCHIVE="$OUTPUT_DIR/${BUNDLE_NAME}.tar.gz"
COPYFILE_DISABLE=1 tar -czf "$ARCHIVE" -C "$WORK_DIR" "$BUNDLE_NAME"
(
  cd "$OUTPUT_DIR"
  sha256_file "${BUNDLE_NAME}.tar.gz" > "${BUNDLE_NAME}.tar.gz.sha256"
)

echo "offline bundle: $ARCHIVE"
cat "$ARCHIVE.sha256"
