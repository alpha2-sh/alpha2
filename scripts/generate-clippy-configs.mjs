#!/usr/bin/env node

import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

const WGPU_BANS = [
  {
    path: "wgpu::Queue::submit",
    reason:
      "use `GpuContext::submit`: a native decoder may share the queue, and only the context holds its lock",
  },
  {
    path: "wgpu::Queue::on_submitted_work_done",
    reason:
      "use `GpuContext::on_submitted_work_done`: wgpu flushes pending writes there, which is a queue submission",
  },
  {
    path: "wgpu::Queue::present",
    reason: "use `GpuContext::present`: presenting is a queue access",
  },
  {
    path: "wgpu::BufferSlice::map_async",
    reason:
      "use `GpuContext::map_async`: wgpu flushes the buffer's pending writes there, which is a queue submission",
  },
  {
    path: "wgpu::Buffer::map_async",
    reason:
      "use `GpuContext::map_async`: wgpu flushes the buffer's pending writes there, which is a queue submission",
  },
  {
    path: "wgpu::Device::poll",
    reason: "use `GpuContext::poll`: wgpu panics there when the device is lost",
  },
  {
    path: "wgpu::util::DeviceExt::create_buffer_init",
    reason:
      "use a buffer mapped at creation and check its range: wgpu panics here when the device is lost",
  },
];

function mathBansFor(ty, suffix) {
  const libmPow = suffix ? `libm::pow${suffix}` : "libm::pow";
  const simple = [
    ["sin", "sin"],
    ["cos", "cos"],
    ["tan", "tan"],
    ["sin_cos", "sincos"],
    ["asin", "asin"],
    ["acos", "acos"],
    ["atan", "atan"],
    ["atan2", "atan2"],
    ["sinh", "sinh"],
    ["cosh", "cosh"],
    ["tanh", "tanh"],
    ["exp", "exp"],
    ["exp2", "exp2"],
    ["exp_m1", "expm1"],
    ["ln", "log"],
    ["ln_1p", "log1p"],
    ["log", "log"],
    ["log2", "log2"],
    ["log10", "log10"],
    ["powf", "pow"],
  ].map(([method, libmFn]) => ({
    path: `${ty}::${method}`,
    reason: `platform math library; use \`libm::${libmFn}${suffix}\``,
  }));

  return [
    ...simple,
    {
      path: `${ty}::powi`,
      reason: `platform math library; \`libm\` has no \`powi\`: multiply, or use \`${libmPow}\``,
    },
    {
      path: `${ty}::cbrt`,
      reason: `platform math library; use \`libm::cbrt${suffix}\``,
    },
    {
      path: `${ty}::hypot`,
      reason: `platform math library; use \`libm::hypot${suffix}\``,
    },
    {
      path: `${ty}::mul_add`,
      reason: "fused multiply-add differs from `a * b + c`; write that",
    },
  ];
}

const DETERMINISM_MATH_BANS = [
  ...mathBansFor("f32", "f"),
  ...mathBansFor("f64", ""),
];

const DOC_VALID_IDENTS_MEDIA = ["OpenEXR", "ACEScg", ".."];
const DOC_VALID_IDENTS_FULL = ["SubRip", "WebVTT", "OpenEXR", "ACEScg", ".."];

const GEOMETRY_KURBO_BANS = [
  {
    path: "kurbo::Affine::rotate",
    reason: "platform trigonometry; use `affine::rotation`",
  },
  {
    path: "kurbo::Affine::rotate_about",
    reason: "platform trigonometry; use `affine::rotation`",
  },
  {
    path: "kurbo::Vec2::hypot",
    reason: "platform `hypot`; use `affine::length`",
  },
  {
    path: "kurbo::Vec2::length",
    reason: "platform `hypot`; use `affine::length`",
  },
  {
    path: "kurbo::Vec2::atan2",
    reason: "platform trigonometry; use `libm::atan2`",
  },
  {
    path: "kurbo::Vec2::angle",
    reason: "platform trigonometry; use `libm::atan2`",
  },
  {
    path: "kurbo::Point::distance",
    reason: "platform `hypot`; use `affine::length`",
  },
  {
    path: "kurbo::flatten",
    reason: "use the raster's own flattening, which uses only `sqrt`",
  },
];

const RENDER_DEVICE_BANS = [
  {
    path: "wgpu::Device::limits",
    reason: "read once in `Renderer::new`; use `Renderer::limits`",
  },
  {
    path: "wgpu::Device::create_bind_group",
    reason:
      "use `Renderer::bind_group`: bind groups are kept by what they bind and counted in the diagnostics",
  },
  {
    path: "wgpu::Device::create_command_encoder",
    reason:
      "use `Renderer::command_encoder`: what the pools let go of must not be destroyed while an encoder that uses it is unsubmitted",
  },
];

const WASM_DEVICE_BANS = [
  {
    path: "wgpu::Device::limits",
    reason: "use `Renderer::limits`, read once per device",
  },
];

/**
 * @typedef {{
 *   path: string,
 *   determinismMath?: boolean,
 *   extraBeforeMath?: Array<{ path: string, reason: string }>,
 *   extraAfterMath?: Array<{ path: string, reason: string }>,
 *   docValidIdents?: string[],
 *   ignoreInteriorMutability?: string[],
 * }} ClippyConfigSpec
 */

/** @type {ClippyConfigSpec[]} */
const CONFIGS = [
  { path: "clippy.toml" },
  { path: "crates/audio/clippy.toml", determinismMath: true },
  {
    path: "crates/compose/clippy.toml",
    determinismMath: true,
    docValidIdents: DOC_VALID_IDENTS_FULL,
  },
  {
    path: "crates/engine/clippy.toml",
    determinismMath: true,
    docValidIdents: DOC_VALID_IDENTS_FULL,
  },
  { path: "crates/eval/clippy.toml", determinismMath: true },
  {
    path: "crates/extensions/clippy.toml",
    docValidIdents: DOC_VALID_IDENTS_MEDIA,
  },
  {
    path: "crates/extensions-web/clippy.toml",
    docValidIdents: DOC_VALID_IDENTS_MEDIA,
  },
  {
    path: "crates/geometry/clippy.toml",
    determinismMath: true,
    extraAfterMath: GEOMETRY_KURBO_BANS,
    docValidIdents: DOC_VALID_IDENTS_FULL,
  },
  {
    path: "crates/host/clippy.toml",
    docValidIdents: DOC_VALID_IDENTS_MEDIA,
    ignoreInteriorMutability: ["alpha2_host_media::remote::SourceLocation"],
  },
  {
    path: "crates/layout/clippy.toml",
    determinismMath: true,
    docValidIdents: DOC_VALID_IDENTS_FULL,
  },
  {
    path: "crates/model/clippy.toml",
    determinismMath: true,
    docValidIdents: DOC_VALID_IDENTS_FULL,
  },
  {
    path: "crates/render/clippy.toml",
    extraBeforeMath: RENDER_DEVICE_BANS,
    determinismMath: true,
  },
  { path: "crates/text/clippy.toml", determinismMath: true },
  {
    path: "crates/wasm/clippy.toml",
    extraBeforeMath: WASM_DEVICE_BANS,
    docValidIdents: DOC_VALID_IDENTS_FULL,
  },
];

function tomlString(value) {
  return JSON.stringify(value);
}

/** @param {ClippyConfigSpec} spec */
function renderConfig(spec) {
  const disallowedMethods = [
    ...WGPU_BANS,
    ...(spec.extraBeforeMath ?? []),
    ...(spec.determinismMath ? DETERMINISM_MATH_BANS : []),
    ...(spec.extraAfterMath ?? []),
  ];

  const blocks = [
    [
      "disallowed-methods = [",
      ...disallowedMethods.map(
        ({ path, reason }) =>
          `  { path = ${tomlString(path)}, reason = ${tomlString(reason)} },`,
      ),
      "]",
    ].join("\n"),
  ];

  if (spec.docValidIdents) {
    const items = spec.docValidIdents.map(tomlString).join(", ");
    blocks.push(`doc-valid-idents = [${items}]`);
  }

  if (spec.ignoreInteriorMutability) {
    const items = spec.ignoreInteriorMutability.map(tomlString).join(", ");
    blocks.push(`ignore-interior-mutability = [${items}]`);
  }

  return `${blocks.join("\n\n")}\n`;
}

function findUnmanagedCrateConfigs() {
  const known = new Set(CONFIGS.map((spec) => spec.path));
  const cratesDir = join(root, "crates");
  const unmanaged = [];
  for (const entry of readdirSync(cratesDir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const rel = `crates/${entry.name}/clippy.toml`;
    if (existsSync(join(root, rel)) && !known.has(rel)) {
      unmanaged.push(rel);
    }
  }
  return unmanaged.sort();
}

const args = process.argv.slice(2);
if (args.length > 1 || (args.length === 1 && args[0] !== "--check")) {
  console.error("Usage: node scripts/generate-clippy-configs.mjs [--check]");
  process.exit(2);
}
const checkOnly = args[0] === "--check";

const drifted = [];
for (const spec of CONFIGS) {
  const absPath = join(root, spec.path);
  const expected = renderConfig(spec);
  const current = existsSync(absPath) ? readFileSync(absPath, "utf8") : null;
  if (current !== expected) {
    if (checkOnly) {
      drifted.push(spec.path);
    } else {
      writeFileSync(absPath, expected, "utf8");
    }
  }
}

const unmanaged = findUnmanagedCrateConfigs();

if (checkOnly) {
  if (drifted.length > 0 || unmanaged.length > 0) {
    for (const rel of drifted) {
      console.error(`clippy config out of date: ${rel}`);
    }
    for (const rel of unmanaged) {
      console.error(`unmanaged clippy config: ${rel}`);
    }
    console.error("Run `node scripts/generate-clippy-configs.mjs` to update.");
    process.exit(1);
  }
} else if (unmanaged.length > 0) {
  for (const rel of unmanaged) {
    console.error(`unmanaged clippy config: ${rel}`);
  }
  process.exit(1);
}
