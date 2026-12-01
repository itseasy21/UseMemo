#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
target=${1:-aarch64-linux-android}
if [ $# -gt 0 ]; then
  shift
fi

# shellcheck source=android-env.sh
source "$root/scripts/android-env.sh" "$target"

case "$target" in
  aarch64-linux-android) tauri_target=aarch64 ;;
  armv7-linux-androideabi) tauri_target=armv7 ;;
  x86_64-linux-android) tauri_target=x86_64 ;;
  *) echo "unsupported target: $target" >&2; exit 2 ;;
esac

if command -v rustup >/dev/null 2>&1; then
  rustup target add "$target"
elif [ -x "$HOME/.cargo/bin/rustup" ]; then
  "$HOME/.cargo/bin/rustup" target add "$target"
fi

pnpm_run() {
  if command -v pnpm >/dev/null 2>&1; then
    pnpm "$@"
  else
    npm exec --yes pnpm@12.11.2 -- "$@"
  fi
}

cd "$root"
if [ ! -d frontend/src-tauri/gen/android ]; then
  pnpm_run --filter @use-memo/frontend tauri android init
fi
node scripts/patch-android-gradle-repos.mjs frontend/src-tauri/gen/android

# Gradle daemons keep the PATH from their first invocation. Use a single-use
# Gradle JVM so the pnpm shim below is visible to Tauri's rustBuild task.
export GRADLE_OPTS="${GRADLE_OPTS:-} -Dorg.gradle.daemon=false"

if ! command -v pnpm >/dev/null 2>&1; then
  memo_pnpm_shim_dir=$(mktemp -d "${TMPDIR:-/tmp}/usememo-android-build-bin.XXXXXX")
  chmod 700 "$memo_pnpm_shim_dir"
  cat >"$memo_pnpm_shim_dir/pnpm" <<'SHIM'
#!/usr/bin/env bash
exec npm exec --yes pnpm@12.11.2 -- "$@"
SHIM
  chmod 700 "$memo_pnpm_shim_dir/pnpm"
  export PATH="$memo_pnpm_shim_dir:$PATH"
fi

pnpm_run --filter @use-memo/frontend tauri android build --debug --apk --target "$tauri_target" --ci "$@"
