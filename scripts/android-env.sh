# Source this file before Android Rust or Tauri builds:
#   source scripts/android-env.sh aarch64-linux-android
# It exports the NDK compiler, linker, CMake toolchain, and transcribe.cpp ABI
# settings that Cargo build scripts cannot infer on their own.

memo_android_target=${1:-aarch64-linux-android}
memo_android_api=${ANDROID_API_LEVEL:-24}

case "$memo_android_target" in
  aarch64-linux-android)
    memo_android_abi=arm64-v8a
    memo_android_clang=aarch64-linux-android
    ;;
  armv7-linux-androideabi)
    memo_android_abi=armeabi-v7a
    memo_android_clang=armv7a-linux-androideabi
    ;;
  x86_64-linux-android)
    memo_android_abi=x86_64
    memo_android_clang=x86_64-linux-android
    ;;
  *)
    echo "unsupported Android Rust target: $memo_android_target" >&2
    return 2 2>/dev/null || exit 2
    ;;
esac

if [ -z "${ANDROID_HOME:-}" ]; then
  for candidate in "$HOME/opt/android-sdk" "$HOME/Android/Sdk" "$HOME/Library/Android/sdk"; do
    if [ -d "$candidate" ]; then
      export ANDROID_HOME="$candidate"
      break
    fi
  done
fi

if [ -z "${ANDROID_HOME:-}" ] || [ ! -d "$ANDROID_HOME" ]; then
  echo "ANDROID_HOME is not set and no Android SDK was found" >&2
  return 2 2>/dev/null || exit 2
fi

if [ -z "${NDK_HOME:-}" ]; then
  if [ -d "$ANDROID_HOME/ndk" ]; then
    memo_latest_ndk=$(ls -1 "$ANDROID_HOME/ndk" 2>/dev/null | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1)
    if [ -n "$memo_latest_ndk" ]; then
      NDK_HOME="$ANDROID_HOME/ndk/$memo_latest_ndk"
    fi
  elif [ -d "$ANDROID_HOME/ndk-bundle" ]; then
    NDK_HOME="$ANDROID_HOME/ndk-bundle"
  fi
fi

if [ -z "${NDK_HOME:-}" ] || [ ! -d "$NDK_HOME" ]; then
  echo "NDK_HOME is not set and no Android NDK was found under $ANDROID_HOME" >&2
  return 2 2>/dev/null || exit 2
fi
export NDK_HOME
export ANDROID_NDK="$NDK_HOME"
export ANDROID_NDK_HOME="$NDK_HOME"
export ANDROID_ABI="$memo_android_abi"

memo_ndk_host_bin="$NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
if [ ! -x "$memo_ndk_host_bin/${memo_android_clang}${memo_android_api}-clang" ]; then
  for host in linux-x86_64 darwin-x86_64 windows-x86_64; do
    if [ -x "$NDK_HOME/toolchains/llvm/prebuilt/$host/bin/${memo_android_clang}${memo_android_api}-clang" ]; then
      memo_ndk_host_bin="$NDK_HOME/toolchains/llvm/prebuilt/$host/bin"
      break
    fi
  done
fi

if [ ! -x "$memo_ndk_host_bin/${memo_android_clang}${memo_android_api}-clang" ]; then
  echo "Android NDK clang for $memo_android_target API $memo_android_api was not found in $NDK_HOME" >&2
  return 2 2>/dev/null || exit 2
fi

memo_env_suffix=$(printf '%s' "$memo_android_target" | tr '-' '_')
eval "export CC_${memo_env_suffix}=\"$memo_ndk_host_bin/${memo_android_clang}${memo_android_api}-clang\""
eval "export CXX_${memo_env_suffix}=\"$memo_ndk_host_bin/${memo_android_clang}${memo_android_api}-clang++\""
eval "export AR_${memo_env_suffix}=\"$memo_ndk_host_bin/llvm-ar\""
eval "export CARGO_TARGET_$(printf '%s' "$memo_env_suffix" | tr '[:lower:]' '[:upper:]')_LINKER=\"$memo_ndk_host_bin/${memo_android_clang}${memo_android_api}-clang\""

if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
  export PATH="$HOME/.cargo/bin:$PATH"
fi

export CMAKE_TOOLCHAIN_FILE="$NDK_HOME/build/cmake/android.toolchain.cmake"
export TRANSCRIBE_CMAKE_ARGS="-DANDROID_ABI=$memo_android_abi -DANDROID_PLATFORM=android-$memo_android_api"

# transcribe.cpp 0.5.2 emits -lpthread for every Unix target. Android's pthread
# implementation is part of libc and the NDK does not ship a separate
# libpthread.so, so give the linker a tiny script that resolves pthread to libc.
# The Android Rust link line also uses libc++_static without libc++abi, which
# leaves C++ exception typeinfo undefined at runtime; add the ABI archive explicitly.
memo_link_shim_dir="${TMPDIR:-/tmp}/usememo-android-link-shims/$memo_android_target"
mkdir -p "$memo_link_shim_dir"
case "$memo_android_abi" in
  arm64-v8a) memo_link_format=elf64-littleaarch64 ;;
  armeabi-v7a) memo_link_format=elf32-littlearm ;;
  x86_64) memo_link_format=elf64-x86-64 ;;
esac
printf 'OUTPUT_FORMAT(%s)\nGROUP ( libc.so )\n' "$memo_link_format" >"$memo_link_shim_dir/libpthread.so"
export RUSTFLAGS="-L native=$memo_link_shim_dir -Clink-arg=-lc++abi${RUSTFLAGS:+ $RUSTFLAGS}"

unset memo_android_target memo_android_api memo_android_abi memo_android_clang memo_env_suffix memo_ndk_host_bin memo_latest_ndk memo_link_shim_dir memo_link_format candidate
