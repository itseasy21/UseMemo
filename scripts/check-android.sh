#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
target=${1:-aarch64-linux-android}
if [ $# -gt 0 ]; then
  shift
fi

# shellcheck source=android-env.sh
source "$root/scripts/android-env.sh" "$target"

if command -v rustup >/dev/null 2>&1; then
  rustup target add "$target"
elif [ -x "$HOME/.cargo/bin/rustup" ]; then
  "$HOME/.cargo/bin/rustup" target add "$target"
fi

if command -v cargo >/dev/null 2>&1; then
  cargo_bin=cargo
elif [ -x "$HOME/.cargo/bin/cargo" ]; then
  cargo_bin="$HOME/.cargo/bin/cargo"
else
  echo "cargo was not found" >&2
  exit 2
fi

cd "$root"
exec "$cargo_bin" check -p use-memo --target "$target" "$@"
