#!/bin/bash
set -e

# Bump the workspace version in Cargo.toml — the single source every build
# reads (crates, MSI, AppImage, deb/rpm, `make version`). Called from the
# `make version-{patch,minor,major}` targets.
#
# Also refreshes the workspace members' entries in Cargo.lock (offline) so
# the lockfile committed with the bump matches the new version — the flatpak
# offline build regenerates its sources from the tag's lockfile and a stale
# one would fail `cargo --offline build`.

KIND=${1:?usage: bump-version.sh <patch|minor|major>}
cd "$(dirname "$0")/.."

CURRENT=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
[ -n "$CURRENT" ] || { echo "failed to read version from Cargo.toml" >&2; exit 1; }
IFS=. read -r MAJ MIN PAT <<<"$CURRENT"

case "$KIND" in
  patch) PAT=$((PAT + 1)) ;;
  minor) MIN=$((MIN + 1)); PAT=0 ;;
  major) MAJ=$((MAJ + 1)); MIN=0; PAT=0 ;;
  *) echo "unknown bump kind: $KIND (want patch|minor|major)" >&2; exit 1 ;;
esac
NEXT="$MAJ.$MIN.$PAT"

# A bump that fails part-way leaves the tree as it found it. The version is
# read back from Cargo.toml, so a half-applied bump re-run skipped a version:
# the failed run had already written 0.12.0, and the retry went to 0.13.0.
TOUCHED=(Cargo.toml Cargo.lock docs/index.html docs/zh/index.html SECURITY.md)
SNAPSHOT=$(mktemp -d)
for f in "${TOUCHED[@]}"; do
  mkdir -p "$SNAPSHOT/$(dirname "$f")"
  cp "$f" "$SNAPSHOT/$f"
done
finish() {
  status=$?
  if [ "$status" -ne 0 ]; then
    for f in "${TOUCHED[@]}"; do cp "$SNAPSHOT/$f" "$f"; done
    echo "bump failed; ${TOUCHED[*]} restored" >&2
  fi
  rm -rf "$SNAPSHOT"
}
trap finish EXIT

# Replace only the first `version = "…"` line — that is [workspace.package]
# (the root [package] uses `version.workspace = true`, which doesn't match).
CURRENT="$CURRENT" NEXT="$NEXT" perl -pi -e \
  's|^version = "\Q$ENV{CURRENT}\E"|version = "$ENV{NEXT}"| && ++$done unless $done' Cargo.toml
grep -q "^version = \"$NEXT\"" Cargo.toml || { echo "failed to bump Cargo.toml" >&2; exit 1; }

# The in-tree crates are path dependencies that also carry a `version` (what
# the published manifests keep) — every one of them moves with the workspace.
CURRENT="$CURRENT" NEXT="$NEXT" perl -pi -e \
  's|^(zedis-[a-z-]+ = \{ path = "crates/zedis-[a-z-]+", version = ")\Q$ENV{CURRENT}\E"|$1$ENV{NEXT}"|' Cargo.toml
IN_TREE_COUNT=$(NEXT="$NEXT" perl -ne '++$n if /^zedis-[a-z-]+ = \{ path = "crates\/zedis-[a-z-]+", version = "\Q$ENV{NEXT}\E"(?:,.*| \})$/; END { print $n + 0, "\n" }' Cargo.toml)
[ "$IN_TREE_COUNT" = 4 ] \
  || { echo "failed to bump the in-tree dependency versions in Cargo.toml" >&2; exit 1; }

cargo update --workspace --offline --quiet

# Landing pages pin the version in several places (nav pill, CTAs, JSON-LD,
# footer). docs/README.md lists this as a release step; do it here so a
# bump cannot leave zedis.net on the previous tag.
for f in docs/index.html docs/zh/index.html; do
  CURRENT="$CURRENT" NEXT="$NEXT" perl -pi -e \
    's/\Q$ENV{CURRENT}\E/$ENV{NEXT}/g' "$f"
  grep -q "$NEXT" "$f" || { echo "failed to bump $f" >&2; exit 1; }
done

# SECURITY.md tracks the latest *line* (0.8.x), not the patch. Refresh it
# when the minor/major moves so "supported versions" cannot lag a release.
OLD_LINE="${CURRENT%.*}"
NEW_LINE="${NEXT%.*}"
if [ "$OLD_LINE" != "$NEW_LINE" ]; then
  OLD_LINE="$OLD_LINE" NEW_LINE="$NEW_LINE" perl -pi -e \
    's/\Q$ENV{OLD_LINE}\E/$ENV{NEW_LINE}/g' SECURITY.md
  grep -q "$NEW_LINE.x" SECURITY.md || { echo "failed to bump SECURITY.md" >&2; exit 1; }
fi

echo "version: $CURRENT -> $NEXT"
