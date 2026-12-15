#!/usr/bin/env bash
# Builds neo for TARGET, runs it when TARGET is the host, and packs it in the layout neo looks
# for its runtime in (<exe dir>/../share/neo/runtime) into dist/neo-vVERSION-TARGET.tar.gz:
#   neo-vVERSION-TARGET/{bin/neo, share/neo/runtime/, README.md, CHANGELOG.md}
# neo-bin's PKGBUILD installs from this archive.
#   build.sh TARGET      # mise run release:build x86_64-unknown-linux-gnu
set -euo pipefail
cd "$(dirname "$0")/../.."
[ $# -eq 1 ] || { echo "usage: $0 TARGET" >&2; exit 2; }
target=$1
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)

cargo build --release --locked --target "$target"
bin=target/$target/release/neo
if [ "$target" = "$(rustc -vV | sed -n 's/^host: //p')" ]; then
    "$bin" --version
fi

name=neo-v$version-$target
stage=target/package
rm -rf "${stage:?}/$name"
mkdir -p "$stage/$name/bin" "$stage/$name/share/neo" dist
cp "$bin" "$stage/$name/bin/"
cp -R runtime "$stage/$name/share/neo/runtime"
cp README.md CHANGELOG.md "$stage/$name/"
tar czf "dist/$name.tar.gz" -C "$stage" "$name"
ls -l dist
