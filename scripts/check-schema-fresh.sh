#!/usr/bin/env bash
# Fails when committed schemas and generated types differ from `npm run generate:schema`.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
fresh="$(mktemp -d)"
trap 'rm -rf "$fresh"' EXIT

cargo run --quiet --manifest-path "$root/Cargo.toml" -p alpha2-render \
  --example emit-effect-catalog -- "$fresh" "$fresh/builtin-effects.json"
cargo run --quiet --manifest-path "$root/Cargo.toml" -p alpha2-model \
  --features schema --example emit-schema -- "$fresh" "$fresh/project-shape.json"
cargo run --quiet --manifest-path "$root/Cargo.toml" -p alpha2-compose \
  --features schema --example emit-compose-schema -- "$fresh" "$fresh/compose-shape.json"
cargo run --quiet --manifest-path "$root/Cargo.toml" -p alpha2-engine \
  --features schema --example emit-plugin-manifest-schema -- "$fresh" "$fresh/plugin-manifest-shape.json"
cargo run --quiet --manifest-path "$root/Cargo.toml" -p alpha2-engine \
  --features schema --example emit-diagnostics-schema -- "$fresh"
status=0
for name in project.v1.schema.json project-limits.v1.json easing-presets.v1.json compose.v1.schema.json compose-core.v1.schema.json effects.v1.json plugin-manifest.v1.json diagnostic-codes.v1.json diagnostics.v1.schema.json; do
  if ! diff -u "$root/schema/$name" "$fresh/$name"; then
    echo "schema/$name is stale; run \`npm run generate:schema\` and commit the result" >&2
    status=1
  fi
done
if ! diff -u "$root/crates/model/src/builtin-effects.json" "$fresh/builtin-effects.json"; then
  echo "crates/model/src/builtin-effects.json is stale; run \`npm run generate:schema\`" >&2
  status=1
fi
if ! diff -q "$root/crates/model/src/project-shape.json" "$fresh/project-shape.json"; then
  echo "crates/model/src/project-shape.json is stale; run \`npm run generate:schema\`" >&2
  status=1
fi
if ! diff -q "$root/crates/compose/src/compose-shape.json" "$fresh/compose-shape.json"; then
  echo "crates/compose/src/compose-shape.json is stale; run \`npm run generate:schema\`" >&2
  status=1
fi
if ! diff -q "$root/crates/engine/src/extract/plugin-manifest-shape.json" "$fresh/plugin-manifest-shape.json"; then
  echo "crates/engine/src/extract/plugin-manifest-shape.json is stale; run \`npm run generate:schema\`" >&2
  status=1
fi
node "$root/scripts/generate-project-types.mjs" --check || status=1
node "$root/scripts/generate-schema-reference.mjs" --check || status=1
exit "$status"
