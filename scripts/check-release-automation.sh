#!/usr/bin/env bash
# Checks that Vox's release process is automated: a tag-triggered workflow that
# builds, signs/notarises and publishes a GitHub Release, and that the version
# is consistent across package.json, tauri.conf.json and Cargo.toml.
# Usage: scripts/check-release-automation.sh   (exit 0 = automated, 1 = gaps found)
set -uo pipefail

cd "$(dirname "$0")/.."
WF=.github/workflows/release.yml
fail=0

check() { # description, command...
    local d="$1"; shift
    if "$@" >/dev/null 2>&1; then printf '  ok    %s\n' "$d"
    else printf '  FAIL  %s\n' "$d"; fail=1; fi
}

[ -f "$WF" ] || { echo "FAIL  $WF is missing: release is not automated"; exit 1; }

echo "Release workflow ($WF):"
check "triggered by version tags (v*)" grep -Eq '^\s*-\s*"?v\*"?' "$WF"
check "builds the app (tauri build)" grep -q 'tauri build\|npm run tauri' "$WF"
check "signs with a Developer ID identity" grep -q APPLE_SIGNING_IDENTITY "$WF"
check "notarises" grep -qi notar "$WF"
check "publishes a GitHub Release" grep -q 'action-gh-release' "$WF"

echo "Version consistency:"
pkg=$(grep -m1 '"version"' package.json | sed -E 's/.*"([0-9][^"]*)".*/\1/')
tauri=$(grep -m1 '"version"' src-tauri/tauri.conf.json | sed -E 's/.*"([0-9][^"]*)".*/\1/')
cargo=$(grep -m1 '^version' src-tauri/Cargo.toml | sed -E 's/.*"([^"]*)".*/\1/')
echo "  package.json=$pkg tauri.conf.json=$tauri Cargo.toml=$cargo"
check "all three versions match" test "$pkg" = "$tauri" -a "$pkg" = "$cargo"

if [ "$fail" -eq 0 ]; then echo "Release process is automated."
else echo "Release automation has gaps."; fi
exit "$fail"
