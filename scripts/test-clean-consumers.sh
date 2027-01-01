#!/bin/sh
# usage: test-clean-consumers.sh [--no-rust] [--rust-only] [--no-editor-browser]
set -eu

no_rust=0
rust_only=0
no_editor_browser=0
for arg in "$@"; do
  case "$arg" in
    --no-rust) no_rust=1 ;;
    --rust-only) rust_only=1 ;;
    --no-editor-browser) no_editor_browser=1 ;;
    *)
      echo "usage: test-clean-consumers.sh [--no-rust] [--rust-only] [--no-editor-browser]" >&2
      exit 2
      ;;
  esac
done
if [ "$rust_only" = 1 ] && [ "$no_rust" = 1 ]; then
  echo "test-clean-consumers.sh: cannot combine --rust-only and --no-rust" >&2
  exit 2
fi

workspace=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT HUP INT TERM

if [ "$rust_only" = 0 ]; then
  cd "$workspace"
  node scripts/check-npm-package.mjs
  package=$(npm pack --workspace alpha2 --pack-destination "$scratch" --silent)
  node_package=$(npm pack --workspace @alpha2-sh/node --pack-destination "$scratch" --silent)
  react_package=$(npm pack --workspace @alpha2-sh/react --pack-destination "$scratch" --silent)
  editor_package=$(npm pack --workspace @alpha2-sh/editor --pack-destination "$scratch" --silent)
  for archive in "$package" "$node_package" "$react_package" "$editor_package"; do
    if tar -tzf "$scratch/$archive" | grep '\.map$'; then
      echo "$archive carries source maps without their sources" >&2
      exit 1
    fi
  done
  mkdir "$scratch/npm-consumer"
  cd "$scratch/npm-consumer"
  npm init --yes --silent >/dev/null
  npm install --ignore-scripts "$scratch/$package" "$scratch/$node_package" "$scratch/$editor_package" --silent
  node --input-type=module -e '
    await Promise.all([
      import("alpha2"), import("alpha2/player"), import("alpha2/exporter"),
      import("alpha2/media"), import("alpha2/text"), import("alpha2/robustness"),
      import("alpha2/audio"), import("alpha2/audio-worker"),
      import("alpha2/audio-timeline"), import("alpha2/project"),
      import("alpha2/audio-worklet"), import("alpha2/effects"),
      import("alpha2/worker"), import("alpha2/wasm"), import("alpha2/builder"),
      import("alpha2/edit"), import("alpha2/captions")
    ]);
  '
  node --input-type=module -e 'import("@alpha2-sh/node")'
  cat > "$scratch/same-by-require.cjs" <<'EOF'
const { createRequire } = require("node:module");
const load = createRequire(`${process.cwd()}/`);
(async () => {
  for (const name of process.argv.slice(2)) {
    if (load(name) !== (await import(load.resolve(name))))
      throw new Error(`require("${name}") and import("${name}") differ`);
  }
})();
EOF
  node "$scratch/same-by-require.cjs" @alpha2-sh/node @alpha2-sh/editor alpha2/project alpha2/builder
  node --input-type=module -e 'const { createEditor } = await import("@alpha2-sh/editor"); createEditor().dispose(); await import("@alpha2-sh/editor/browser");'
  if [ "$no_editor_browser" = 0 ]; then
    (cd "$workspace" && npm run test:editor:package)
  fi

  # Servers install with --omit=optional; the client must not need mediabunny.
  mkdir "$scratch/server-consumer"
  cd "$scratch/server-consumer"
  npm init --yes --silent >/dev/null
  npm install --ignore-scripts --omit=optional "$scratch/$package" "$scratch/$node_package" --silent
  test ! -e node_modules/mediabunny
  node --input-type=module -e 'await import("@alpha2-sh/node")'

  mkdir "$scratch/react-consumer"
  cd "$scratch/react-consumer"
  npm init --yes --silent >/dev/null
  npm install --ignore-scripts "$scratch/$package" "$scratch/$react_package" react react-dom --silent
  node --input-type=module -e '
    const { createElement } = await import("react");
    const { renderToString } = await import("react-dom/server");
    const { Alpha2Canvas } = await import("@alpha2-sh/react");
    const html = renderToString(createElement(Alpha2Canvas, {
      createPlayer: () => ({ initialize: async () => {}, present: async () => undefined, dispose() {} }),
      timeTicks: 0n, width: 16, height: 9,
    }));
    if (!html.includes("aspect-ratio:16 / 9")) throw new Error(html);
  '
  node "$scratch/same-by-require.cjs" @alpha2-sh/react
  cd "$scratch/npm-consumer"
  # Read as bytes because GNU and BSD od format text differently.
  node -e '
    const { readFileSync } = require("node:fs");
    for (const file of process.argv.slice(1)) {
      const magic = readFileSync(file).subarray(0, 4).toString("hex");
      if (magic !== "0061736d") throw new Error(`${file} starts with ${magic}, not the wasm magic 0061736d`);
    }
  ' node_modules/alpha2/wasm/alpha2_wasm_bg.wasm node_modules/alpha2/wasm/alpha2_audio_worklet.wasm
fi

if [ "$no_rust" = 0 ]; then
  mkdir "$scratch/rust-consumer"
  cd "$scratch/rust-consumer"
  cargo init --lib --name alpha2_consumer --quiet
  cat >> Cargo.toml <<EOF
alpha2-engine = { path = "$workspace/crates/engine" }
alpha2-native = { path = "$workspace/crates/native" }
EOF
  if [ -n "${ALPHA2_CONSUMER_TARGET_DIR:-}" ]; then
    case "$ALPHA2_CONSUMER_TARGET_DIR" in
      /*) target_dir=$ALPHA2_CONSUMER_TARGET_DIR ;;
      *) target_dir=$workspace/$ALPHA2_CONSUMER_TARGET_DIR ;;
    esac
    CARGO_TARGET_DIR="$target_dir" cargo check --quiet
  else
    cargo check --quiet
  fi
fi
