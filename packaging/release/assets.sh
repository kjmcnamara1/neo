#!/usr/bin/env bash
# Adds SHA256SUMS to dist/ and writes the release notes to notes.md: the CHANGELOG.md section of
# this version, or [Unreleased] for a pre-release before it.
#   assets.sh            # mise run release:assets
set -euo pipefail
cd "$(dirname "$0")/../.."
v=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
(cd dist && sha256sum neo-* > SHA256SUMS)

section() {
    awk -v h="## [$1]" 'index($0, h) == 1 { on = 1; next } /^## \[/ { on = 0 } on' CHANGELOG.md
}
section "$v" > notes.md
[ -n "$(tr -d '[:space:]' < notes.md)" ] || section Unreleased > notes.md
[ -n "$(tr -d '[:space:]' < notes.md)" ] || echo "See CHANGELOG.md." > notes.md
cat notes.md
