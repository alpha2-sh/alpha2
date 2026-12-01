// A provider trap restarts the module asynchronously without a fetch, on the main thread whatever
// the module's size, and the old sources open again.
export function extensionModuleRestart() {
  return `
const { loadExtensions, ExtensionModuleError, ExtensionModuleRestartingError, StaleExtensionSourceError } = await import("/packages/js/alpha2/dist/extensions.js");
const glue = await import("alpha2/extensions-wasm");
let failedLoad = false;
try { await loadExtensions("/missing/alpha2_extensions_bg.wasm"); } catch { failedLoad = true; }
const extensions = await loadExtensions("/packages/js/alpha2/wasm/alpha2_extensions_bg.wasm");
const svg = new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#f00"/></svg>');
const fit = { width: 8, height: 8 };
const first = extensions.open({ format: "svg" }, svg);
const second = extensions.open({ format: "svg" }, svg);
const render = glue.ExtensionRegistry.prototype.render;
glue.ExtensionRegistry.prototype.render = function (...args) {
  glue.ExtensionRegistry.prototype.render = render;
  // @ts-expect-error wasm-bindgen glue: a repeated initSync returns the live exports; __wbg_ptr is its private handle.
  glue.initSync().extensionregistry_open(this.__wbg_ptr, 0xffffff00, 200, 0, 0);
  return render.apply(this, args);
};
let restarted = null;
try { first.render(0n, fit); } catch (error) { restarted = error; }
glue.ExtensionRegistry.prototype.render = render;
let refused = false;
try { extensions.open({ format: "svg" }, svg); } catch (error) { refused = error instanceof ExtensionModuleRestartingError; }
await extensions.ready();
let stale = false;
try { second.render(0n, fit); } catch (error) { stale = error instanceof StaleExtensionSourceError; }
const pixel = [...extensions.open({ format: "svg" }, svg).render(0n, fit).pixels.subarray(0, 4)];
report({
  ok: failedLoad && restarted instanceof ExtensionModuleError && restarted.cause instanceof WebAssembly.RuntimeError && refused && stale && pixel.join() === "255,0,0,255",
  failedLoad,
  refused,
  restarted: String(restarted?.message),
  stale,
  pixel,
});
`;
}

// SVGs past a budget are refused within the module's 1 MiB stack without stopping it.
export function extensionSvgBudgets() {
  return `
const { loadExtensions, ExtensionModuleError } = await import("/packages/js/alpha2/dist/extensions.js");
const extensions = await loadExtensions("/packages/js/alpha2/wasm/alpha2_extensions_bg.wasm");
const doc = (body, size = 64) => '<svg xmlns="http://www.w3.org/2000/svg" width="' + size + '" height="' + size + '">' + body + '</svg>';
const nested = (levels) => doc('<g opacity=".99">'.repeat(levels) + '<rect width="8" height="8"/>' + '</g>'.repeat(levels));
let entities = '<!ENTITY d0 ' + "'" + '<rect width="8" height="8"/>' + "'" + '>';
for (let level = 1; level <= 4; level++) entities += '<!ENTITY d' + level + ' "' + '<g>'.repeat(90) + '&d' + (level - 1) + ';' + '</g>'.repeat(90) + '">';
const packed = new Uint8Array(await new Response(new Blob([doc(' '.repeat(40 << 20), 8)]).stream().pipeThrough(new CompressionStream("gzip"))).arrayBuffer());
let binary = "";
for (let at = 0; at < packed.length; at += 0x8000) binary += String.fromCharCode(...packed.subarray(at, at + 0x8000));
const patterns = (links, ring) => {
  let body = "";
  for (let at = 0; at < links; at++) {
    const next = at + 1 < links ? at + 1 : ring ? 0 : -1;
    body += '<pattern id="r' + at + '" width="1" height="1"><rect width="1" height="1"' + (next >= 0 ? ' fill="url(#r' + next + ')"' : "") + "/></pattern>";
  }
  return doc(body + '<rect width="5" height="5" fill="url(#r0)"/>');
};
let masks = '<mask id="m0"><rect width="1" height="1" fill="#fff"/></mask>';
for (let level = 1; level <= 20; level++) masks += '<mask id="m' + level + '">' + ('<rect width="1" height="1" mask="url(#m' + (level - 1) + ')"/>').repeat(2) + "</mask>";
const documents = {
  nestedAsDeepAsAllowed: nested(254),
  patternsAsDeepAsAllowed: patterns(50, false),
  patternsTooDeep: patterns(51, false),
  patternRing: patterns(3, true),
  doublingMasks: doc(masks + '<rect width="10" height="10" mask="url(#m20)"/>'),
  nestedTooDeep: nested(100000),
  entitiesTooDeep: '<!DOCTYPE svg [' + entities + ']>' + doc('&d4;'),
  entityElements: '<!DOCTYPE svg [<!ENTITY b "' + '<g/>'.repeat(1000) + '">]>' + doc('&b;'.repeat(10000)),
  entityAttribute: '<!DOCTYPE svg [<!ENTITY t "' + "x".repeat(1000) + '"><!ENTITY m "' + "&t;".repeat(255) + '">]>' + doc('<desc id="' + "&m;".repeat(200) + '"/>'),
  morphology400: doc('<filter id="f" x="0" y="0" width="1" height="1"><feMorphology operator="dilate" radius="400"/></filter><rect width="1920" height="1080" fill="red" filter="url(#f)"/>', 1920),
  backtrackingRule: doc('<style>x g g g g g rect{fill:red}</style>' + '<g>'.repeat(100) + '<rect width="1" height="1"/>'.repeat(10) + '</g>'.repeat(100)),
  gzipBomb: doc('<image width="8" height="8" href="data:image/svg+xml;base64,' + btoa(binary) + '"/>', 8),
};
const outcomes = {};
for (const [name, text] of Object.entries(documents)) {
  const started = performance.now();
  let outcome;
  try {
    const source = extensions.open({ format: "svg" }, new TextEncoder().encode(text));
    source.render(0n, { width: 64, height: 64 });
    outcome = "drawn";
  } catch (error) {
    outcome = (error instanceof ExtensionModuleError ? "module stopped: " : "refused: ") + String(error?.message ?? error);
  }
  outcomes[name] = { outcome: outcome.slice(0, 160), ms: Math.round(performance.now() - started) };
}
const refused = (name) => outcomes[name].outcome.startsWith("refused: ") && outcomes[name].outcome.includes("too large");
// usvg keeps a decode of an embedded image per copy; the source reports all of them.
const noise = new OffscreenCanvas(256, 256);
const context = noise.getContext("2d");
const pixels = context.createImageData(256, 256);
for (let at = 0; at < pixels.data.length; at += 65536) crypto.getRandomValues(pixels.data.subarray(at, at + 65536));
for (let at = 3; at < pixels.data.length; at += 4) pixels.data[at] = 255;
context.putImageData(pixels, 0, 0);
const png = new Uint8Array(await (await noise.convertToBlob({ type: "image/png" })).arrayBuffer());
let encoded = "";
for (let at = 0; at < png.length; at += 0x8000) encoded += String.fromCharCode(...png.subarray(at, at + 0x8000));
const copies = extensions.open({ format: "svg" }, new TextEncoder().encode(doc(
  '<defs><image id="i" width="4" height="4" href="data:image/png;base64,' + btoa(encoded) + '"/></defs>' +
    '<use href="#i"/>'.repeat(10),
)));
const resident = { png: png.length, residentBytes: copies.residentBytes };
report({
  resident,
  ok: outcomes.nestedAsDeepAsAllowed.outcome === "drawn"
    && outcomes.patternsAsDeepAsAllowed.outcome === "drawn"
    && outcomes.patternRing.outcome.startsWith("refused: ") && outcomes.patternRing.outcome.includes("refers to itself")
    && ["nestedTooDeep", "patternsTooDeep", "doublingMasks", "entitiesTooDeep", "entityElements", "entityAttribute", "morphology400", "backtrackingRule", "gzipBomb"].every(refused)
    && Object.values(outcomes).every((o) => o.ms < 20000)
    && resident.residentBytes >= 10 * resident.png,
  outcomes,
});
`;
}

// The browser module must agree with the native providers on visual-provider-contract.json.
export function extensionProviderContract() {
  return `
const { loadExtensions, ExtensionModuleError } = await import("/packages/js/alpha2/dist/extensions.js");
const extensions = await loadExtensions("/packages/js/alpha2/wasm/alpha2_extensions_bg.wasm");
const contract = await (await fetch("/tests/cases/visual-provider-contract.json")).json();
const kind = (error) =>
  error instanceof ExtensionModuleError ? "module stopped: " + error.message : String(error?.message ?? error).split(":")[0];
/** @returns {import("/packages/js/alpha2/dist/project.js").ProviderSource} */
const sourceFor = (provider, report) =>
  provider === "svg" ? { format: "svg" }
  : provider === "lottie" ? (report?.item ? { format: "lottie", animation: report.item } : { format: "lottie" })
  : provider === "exr" ? { format: "exr" }
  : provider === "pdf" ? { format: "pdf", page: Number(report?.item ?? 1) }
  : { format: "animated_image" };
const frameCount = (timing) => timing.kind === "static" ? 1 : timing.kind === "frames" ? timing.durations.length : timing.frames;
// FrameRate::frame_start at 120,000 ticks a second.
const frameTicks = (timing, index) =>
  timing.kind === "frames" ? BigInt(timing.durations.slice(0, index).reduce((sum, d) => sum + d, 0))
  : timing.kind === "rate" ? (BigInt(index) * 120000n * BigInt(timing.rate.den)) / BigInt(timing.rate.num)
  : 0n;
const bytesOf = async (c) => {
  if (c.file !== undefined) return new Uint8Array(await (await fetch("/tests/" + c.file)).arrayBuffer());
  if (c.text !== undefined) return new TextEncoder().encode(c.text);
  return Uint8Array.from(atob(c.base64), (ch) => ch.charCodeAt(0));
};
const wrong = [];
for (const c of contract.cases) {
  const bytes = await bytesOf(c);
  const reached = { probe: "none" };
  let probed = null;
  try {
    probed = await extensions.probe(bytes);
    if (probed !== null) Object.assign(reached, { probe: "ok", provider: probed.provider });
  } catch (error) {
    reached.probe = kind(error);
    reached.provider = c.provider;
  }
  if (probed !== null) {
    const { provider, report } = probed;
    Object.assign(reached, { size: [report.width, report.height], frames: frameCount(report.timing) });
    let source = null;
    try {
      source = extensions.open(sourceFor(provider, report), bytes);
      reached.open = "ok";
    } catch (error) {
      reached.open = kind(error);
    }
    if (source !== null) {
      reached.renders = [];
      for (const { frame, fit } of c.renders ?? []) {
        const index = Math.min(frame, frameCount(report.timing) - 1);
        try {
          const rendered = source.render(frameTicks(report.timing, index), { width: fit[0], height: fit[1] });
          reached.renders.push({ frame, fit, size: [rendered.width, rendered.height] });
        } catch (error) {
          reached.renders.push({ frame, fit, refused: kind(error) });
        }
      }
      source.release?.();
    }
  }
  const conclusion = (o) =>
    JSON.stringify([
      ...["probe", "provider", "open", "size", "frames"].map((key) => o[key] ?? null),
      (o.renders ?? null)?.map((r) => [r.frame, r.fit, r.size ?? null, r.refused ?? null]) ?? null,
    ]);
  if (conclusion(reached) !== conclusion(c)) wrong.push({ name: c.name, listed: conclusion(c), reached: conclusion(reached) });
}
// LaTeX reads no bytes, so it is outside the probe contract.
try {
  const formula = extensions.open({ format: "latex", latex: String.raw\`\\frac{a}{b}\`, font_size: 64 });
  const drawn = formula.render(0n, { width: 0, height: 0 });
  if (drawn.width < 8 || drawn.height < 8 || !drawn.pixels.some((sample) => sample > 0))
    wrong.push({ name: "a LaTeX formula", reached: \`\${drawn.width}x\${drawn.height}, blank\` });
  formula.release?.();
} catch (error) {
  wrong.push({ name: "a LaTeX formula", reached: String(error?.message ?? error) });
}
report({ ok: wrong.length === 0, cases: contract.cases.length + 1, wrong });
`;
}
