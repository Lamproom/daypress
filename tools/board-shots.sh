#!/usr/bin/env bash
# Draw every drawer tab headless, against directories of its own.
# Usage: board-shots.sh <dir with the binaries> [output dir]
set -euo pipefail
bin="$(realpath "$1")"
root="$(git rev-parse --show-toplevel)"
work="$(mktemp -d)"
out="$(realpath -m "${2:-$work/shots}")"
mkdir -p "$out" "$work"/{config,state,run,cache}
export DAYPRESS_CONFIG_DIR="$work/config" DAYPRESS_STATE_DIR="$work/state" \
  DAYPRESS_RUNTIME_DIR="$work/run" DAYPRESS_CACHE_DIR="$work/cache" \
  DAYPRESS_PLATES_DIR="$root/plates" DAYPRESS_APPLY_CMD=true BAR_ANCHOR_STATE_DIR="$work/suite" \
  BAR_ANCHOR_CONFIG="${SHOTS_BAR_CONFIG:-$work/bar-anchor.toml}"
if [[ -n ${BAR_ANCHOR_STYLE:-} ]]; then
  export BAR_ANCHOR_STYLE
fi
export GDK_BACKEND=broadway BROADWAY_DISPLAY=:19
unset WAYLAND_DISPLAY DISPLAY
gtk4-broadwayd :19 >"$work/broadwayd.log" 2>&1 &
broadway=$!
trap 'kill "$broadway" 2>/dev/null || true; rm -rf "$work"' EXIT
sleep 1

"$bin/daypress" apply --plate amanita-muscaria
for tab in today calendar catalog; do
  timeout 60 "$bin/daypress-board" --shot "$out/board-$tab.png" "$tab"
  test -s "$out/board-$tab.png"
done
if "$bin/daypress-board" --shot "$work/missing/x.png" today; then
  echo "error: a screenshot that could not be saved exited 0" >&2
  exit 1
fi
