#!/usr/bin/env bash
set -euo pipefail

dest=${1:?destination directory required}
version=1.4.321.0
sha256=a60c30206108146acd9f6fdcc20df651e557f7ef7b7ed2d7f367b7bc6a5f45a8
url="https://sdk.lunarg.com/sdk/download/${version}/linux/vulkansdk-linux-x86_64-${version}.tar.xz"

mkdir -p "$dest"
if [ -x "$dest/x86_64/bin/glslc" ] && [ -f "$dest/x86_64/include/vulkan/vulkan.hpp" ] && [ -f "$dest/x86_64/lib/libvulkan.so.1.4.321" ]; then
  exit 0
fi

archive=$(mktemp)
trap 'rm -f "$archive"' EXIT
curl -fL --retry 3 -A 'Mozilla/5.0' -o "$archive" "$url"
echo "$sha256  $archive" | sha256sum -c -
tar -xJf "$archive" -C "$dest" --strip-components=1 \
  "${version}/x86_64/bin/glslc" \
  "${version}/x86_64/include" \
  "${version}/x86_64/lib/libvulkan.so" \
  "${version}/x86_64/lib/libvulkan.so.1" \
  "${version}/x86_64/lib/libvulkan.so.1.4.321"
chmod +x "$dest/x86_64/bin/glslc"
"$dest/x86_64/bin/glslc" --version | head -n 1
