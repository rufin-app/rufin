#!/usr/bin/env bash
# Inside a Linux packaging container: build Musid from SOURCE_DIR and install it into
# STAGING_DIR as if /usr were the prefix. Every Linux package starts here.
#
# Usage: container-build.sh SOURCE_DIR STAGING_DIR [JOBS]
set -euo pipefail

source_dir=$(readlink -f "$1")
staging=$(readlink -f "$2")
jobs=${3:-"$(nproc)"}
minimum_rust=1.96

cd "$source_dir"
# The packages build the player alone, from the pruned workspace each of them shares.
cp packaging/linux/Cargo.toml Cargo.toml
cp packaging/linux/Cargo.lock Cargo.lock

rust_is_new_enough() {
  command -v rustc >/dev/null 2>&1 || return 1
  local found
  found=$(rustc --version | awk '{print $2}')
  [ "$(printf '%s\n%s\n' "$minimum_rust" "$found" | sort -V | head -n 1)" = "$minimum_rust" ]
}

if ! rust_is_new_enough; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain stable
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi
rust_is_new_enough || { echo "rustc $(rustc --version) is older than $minimum_rust" >&2; exit 1; }
rustc --version
cargo --version

# The build itself is frozen, so every crate is downloaded here, once.
export CARGO_TARGET_DIR="$source_dir/target"
cargo fetch --locked
cmake \
  -S . \
  -B build \
  -G Ninja \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX=/usr \
  -DRUFIN_BUILD_IDENTITY=stable \
  -DRUFIN_CARGO_FROZEN=ON
cmake --build build --target rufin --parallel "$jobs"

rm -rf "$staging"
DESTDIR="$staging" cmake --install build
# The executable keeps the name it always had; Musid is reachable under its own name too.
ln -s rufin "$staging/usr/bin/musid"
