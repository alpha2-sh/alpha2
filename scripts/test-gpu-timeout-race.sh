#!/usr/bin/env bash
# Runs the Vulkan wait-timeout setter test under ThreadSanitizer. No GPU is needed.
set -euo pipefail
cd "$(dirname "$0")/.."
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
read -r -a ffmpeg_cflags <<< "$(pkg-config --cflags libavutil)"
"${CC:-cc}" -std=c11 -D_XOPEN_SOURCE=700 -O1 -g -fsanitize=thread -fPIE -pie \
  -Icrates/build-support/include -Icrates/native-gpu/include "${ffmpeg_cflags[@]}" \
  crates/native-gpu/c/vulkan.c \
  crates/native-gpu/tests/timeout_config.c \
  -l:libvulkan.so.1 -pthread -o "$scratch/timeout-config"
# Avoid ASLR placing libraries inside GCC TSan's reserved shadow range.
TSAN_OPTIONS=halt_on_error=1 setarch "$(uname -m)" -R "$scratch/timeout-config"
echo 'GPU timeout configuration: ThreadSanitizer passed'
