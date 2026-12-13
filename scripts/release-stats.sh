#!/bin/bash
set -euo pipefail

# Print download statistics for vicanso/zedis GitHub releases using read-only
# `gh api` + `jq`. Reports per-release totals and breakdowns by build variant
# (standard desktop vs GPUI Fast) and platform (macOS / Windows / Linux).
#
# Usage:
#   scripts/release-stats.sh [--limit N] [--repo OWNER/REPO]

REPO="vicanso/zedis"
LIMIT=0

while [ $# -gt 0 ]; do
  case "$1" in
    --limit)
      shift
      LIMIT="${1:-0}"
      ;;
    --repo)
      shift
      REPO="${1:-}"
      ;;
    -h | --help)
      sed -n '4,10p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      exit 2
      ;;
  esac
  shift
done

command -v gh >/dev/null 2>&1 || { echo "gh (GitHub CLI) is required" >&2; exit 1; }
command -v jq >/dev/null 2>&1 || { echo "jq is required" >&2; exit 1; }
[ -n "$REPO" ] || { echo "--repo requires OWNER/REPO" >&2; exit 2; }

raw_releases="$(gh api --paginate "repos/${REPO}/releases")"

echo "=== Downloads per release ($REPO) ==="
printf "%-14s %-10s %10s %10s %8s %8s %9s %8s %8s\n" \
  "TAG" "PUBLISHED" "INSTALLERS" "STANDARD" "FAST" "MACOS" "WINDOWS" "LINUX" "META"

printf '%s' "$raw_releases" | jq -rs --argjson limit "$LIMIT" '
  add
  | (if $limit > 0 then .[0:$limit] else . end)
  | def is_meta: (.name == "latest.json" or .name == "SHA256SUMS");
    def is_fast: (.name | test("-fast\\."));
    def platform:
      if (.name | endswith(".dmg")) then "macos"
      elif (.name | test("-windows|\\.msi$|\\.msi\\.zip$|\\.exe\\.zip$")) then "windows"
      elif (.name | test("-linux|\\.deb$|\\.rpm$|\\.AppImage")) then "linux"
      else "other"
      end;
    def summarize:
      . as $assets
      | {
          installers: ([$assets[] | select(is_meta | not) | .download_count] | add // 0),
          standard:   ([$assets[] | select((is_meta | not) and (is_fast | not)) | .download_count] | add // 0),
          fast:       ([$assets[] | select((is_meta | not) and is_fast) | .download_count] | add // 0),
          macos:      ([$assets[] | select((is_meta | not) and platform == "macos") | .download_count] | add // 0),
          windows:    ([$assets[] | select((is_meta | not) and platform == "windows") | .download_count] | add // 0),
          linux:      ([$assets[] | select((is_meta | not) and platform == "linux") | .download_count] | add // 0),
          meta:       ([$assets[] | select(is_meta) | .download_count] | add // 0)
        };
    . as $rels
    | ($rels[] | [
        .tag_name,
        ((.published_at // .created_at // "")[0:10]),
        (.assets | summarize | .installers, .standard, .fast, .macos, .windows, .linux, .meta)
      ]),
      (
        [$rels[].assets[]] | summarize | [
          "TOTAL",
          "-",
          .installers, .standard, .fast, .macos, .windows, .linux, .meta
        ]
      )
    | @tsv
' | while IFS=$'\t' read -r tag published installers standard fast macos windows linux meta; do
  printf "%-14s %-10s %10s %10s %8s %8s %9s %8s %8s\n" \
    "$tag" "$published" "$installers" "$standard" "$fast" "$macos" "$windows" "$linux" "$meta"
done

echo
echo "=== Asset category breakdown ==="
printf "%-24s %12s %8s\n" "CATEGORY" "DOWNLOADS" "SHARE"

printf '%s' "$raw_releases" | jq -rs --argjson limit "$LIMIT" '
  add
  | (if $limit > 0 then .[0:$limit] else . end)
  | [.[].assets[]]
  | def is_meta: (.name == "latest.json" or .name == "SHA256SUMS");
    def is_fast: (.name | test("-fast\\."));
    def platform:
      if (.name | endswith(".dmg")) then "macOS"
      elif (.name | test("-windows|\\.msi$|\\.msi\\.zip$|\\.exe\\.zip$")) then "Windows"
      elif (.name | test("-linux|\\.deb$|\\.rpm$|\\.AppImage")) then "Linux"
      else "Other"
      end;
    def bucket(cat_name; pred):
      {
        label: cat_name,
        count: ([.[] | select(pred) | .download_count] | add // 0)
      };
    ([.[] | select(is_meta | not) | .download_count] | add // 0) as $inst_total
    | [
        bucket("Standard desktop"; (is_meta | not) and (is_fast | not)),
        bucket("GPUI Fast desktop"; (is_meta | not) and is_fast),
        bucket("macOS (standard)"; (is_meta | not) and platform == "macOS" and (is_fast | not)),
        bucket("macOS (GPUI Fast)"; (is_meta | not) and platform == "macOS" and is_fast),
        bucket("Windows (standard)"; (is_meta | not) and platform == "Windows" and (is_fast | not)),
        bucket("Windows (GPUI Fast)"; (is_meta | not) and platform == "Windows" and is_fast),
        bucket("Linux (standard)"; (is_meta | not) and platform == "Linux" and (is_fast | not)),
        bucket("Linux (GPUI Fast)"; (is_meta | not) and platform == "Linux" and is_fast),
        bucket("Other / unclassified"; (is_meta | not) and platform == "Other"),
        bucket("Metadata (latest/SHA)"; is_meta)
      ]
    | .[]
    | [
        .label,
        .count,
        (if .label == "Metadata (latest/SHA)" then "-"
         elif $inst_total > 0 then ((((.count * 1000 / $inst_total) | round) / 10 | tostring) + "%")
         else "0%" end)
      ]
    | @tsv
' | while IFS=$'\t' read -r label count share; do
  printf "%-24s %12s %8s\n" "$label" "$count" "$share"
done
