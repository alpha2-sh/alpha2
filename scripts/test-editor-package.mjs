// Usage: node scripts/test-editor-package.mjs [--browser chrome|edge|safari|firefox]
import {
  mkdtemp,
  readFile,
  writeFile,
  cp,
  rm,
  readdir,
  mkdir,
} from "node:fs/promises";
import { execFileSync } from "node:child_process";
import { realpathSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { resolve, join, extname } from "node:path";
import { browserForRun, openBrowserSession } from "./lib/browser-page.mjs";
import { probePage, probeRun } from "./lib/browser-probe.mjs";
import {
  recordSkip,
  virtualMachineEncoderStall,
  virtualMachineWorkerDecoder,
} from "./lib/capabilities.mjs";
import {
  animatedGif,
  largeLottie,
  refusedProviderFiles,
} from "./lib/extension-import-fixtures.mjs";
import { harnessTiming } from "./lib/test-report.mjs";
const pageBrowser = browserForRun({
  argv: process.argv.slice(2),
  required: true,
});
// The long form of the path: Windows' temp directory has an 8.3 short name (RUNNER~1), and Vite
// switches to the native realpath, which expands it, partway through a build, so one module could
// be bundled under both names.
const dir = realpathSync.native(
  await mkdtemp(join(tmpdir(), "alpha2-editor-packed-")),
);
const run = (file, args, options = {}) =>
  execFileSync(file, args, {
    cwd: dir,
    encoding: "utf8",
    stdio: "pipe",
    ...options,
  });
// npm is a `.cmd` on Windows, which execFile cannot start without a shell, so Node runs
// `npm_execpath`.
const npm = (args, options) =>
  /\.[cm]?js$/.test(process.env.npm_execpath ?? "")
    ? run(process.execPath, [process.env.npm_execpath, ...args], options)
    : run("npm", args, { shell: process.platform === "win32", ...options });
let server;
/** @type {import("./lib/browser-page.mjs").BrowserSession | null} */
let session = null;
try {
  const tarballs = [];
  for (const name of ["alpha2", "editor"]) {
    const packed = JSON.parse(
      npm([
        "pack",
        resolve("packages", "js", name),
        "--json",
        "--pack-destination",
        dir,
      ]),
    )[0];
    tarballs.push(join(dir, packed.filename));
  }
  await cp("tests/fixtures/editor-consumer", dir, { recursive: true });
  // The READMEs' override: mediabunny 1.56.2 pins @types/dom-webcodecs 0.1.13, which clashes with
  // TypeScript 5.9's DOM library.
  await writeFile(
    join(dir, "package.json"),
    JSON.stringify({
      private: true,
      type: "module",
      overrides: { "@types/dom-webcodecs": "0.1.19" },
    }),
  );
  // Not `--offline`: `npm ci` caches no registry metadata, so ranges could not resolve.
  npm([
    "install",
    "--ignore-scripts",
    "--prefer-offline",
    "--no-audit",
    "--no-fund",
    ...tarballs,
  ]);
  run(process.execPath, [
    "--input-type=module",
    "-e",
    `const native=await import('@alpha2-sh/editor/native-client');if(typeof native.createNativeClient!=='function')throw Error('native client export');const e=await import('@alpha2-sh/editor');if(typeof window!=='undefined')throw Error('DOM');const s=e.createEditor();s.dispose();`,
  ]);
  await writeFile(
    join(dir, "consumer.ts"),
    `import { createEditor, createEmptyDocument, type Command } from '@alpha2-sh/editor';\nimport { createBrowserBridge, createMediaAdapter, createWorkerPreview } from '@alpha2-sh/editor/browser';\nimport { createNativeClient } from '@alpha2-sh/editor/native-client';\nconst native=createNativeClient({baseUrl:'http://localhost/api/native'});void native.dispose();\nconst editor=createEditor({document:createEmptyDocument()});const command:Command={type:'project.update',patch:{name:'typed'}};editor.dispatch(command); const bridge=createBrowserBridge({editor,runtimeAssets:{wasmUrl:'engine.wasm',extensionsWorkerFactory:()=>new Worker('extensions-worker.js')},mediaAdapter:createMediaAdapter({extensionsWasmUrl:'extensions.wasm'})});void bridge.dispose(); const worker=createWorkerPreview(new Worker('worker.js'),{sessionId:'typed',canvas:new OffscreenCanvas(64,48)}); void worker.dispose(); editor.dispose();\n`,
  );
  const typecheck = (file, options = {}) =>
    writeFile(
      join(dir, "tsconfig.json"),
      JSON.stringify({
        compilerOptions: {
          noEmit: true,
          strict: true,
          target: "ES2022",
          module: "NodeNext",
          moduleResolution: "NodeNext",
          ...options,
        },
        files: [file],
      }),
    ).then(() =>
      run(process.execPath, [
        resolve("node_modules/typescript/bin/tsc"),
        "-p",
        "tsconfig.json",
      ]),
    );
  await typecheck("consumer.ts");
  // mediabunny's declarations reference @types/dom-webcodecs and `Disposable`.
  await writeFile(
    join(dir, "mediabunny-consumer.ts"),
    `import * as wasm from 'alpha2/wasm';\nimport { audioEncoderSampleRate, MediabunnySink } from 'alpha2/mediabunny';\nconst audioSampleRate = await audioEncoderSampleRate('aac', { sampleRate: 22050, numberOfChannels: 2, bitrate: 128000 });\nconst sink = new MediabunnySink({ container: 'mp4', audioCodec: 'aac', audioBitrate: 128000, audioSampleRate: audioSampleRate ?? undefined, audioResampler: wasm, destination: { kind: 'memory', maxBytes: 1 << 20 } });\nvoid sink.finish();\n`,
  );
  await typecheck("mediabunny-consumer.ts", {
    lib: ["ES2022", "ESNext.Disposable", "DOM", "DOM.Iterable"],
  });
  await mkdir(join(dir, "public"), { recursive: true });
  await cp(
    "tests/corpus/h264-long-gop.mp4",
    join(dir, "public/test-video.mp4"),
  );
  await cp(
    "tests/corpus/h264-1080p.mp4",
    join(dir, "public/test-video-1080p.mp4"),
  );
  await cp(
    "tests/corpus/audio-only-aac-priming.m4a",
    join(dir, "public/test-audio.m4a"),
  );
  await writeFile(
    join(dir, "public/clip.gif"),
    animatedGif({ width: 1280, height: 720, frames: 125 }),
  );
  await writeFile(
    join(dir, "public/squares.json"),
    largeLottie({ layers: 20000 }),
  );
  // Read by its own provider module, which the bundle must ship and load on demand.
  await cp("tests/corpus/extensions/pages.pdf", join(dir, "public/pages.pdf"));
  for (const [name, text] of Object.entries(refusedProviderFiles))
    await writeFile(join(dir, "public", name), text);
  const build = run(process.execPath, [
    resolve("node_modules/vite/bin/vite.js"),
    "build",
    "--base=/editor/",
  ]);
  const files = await readdir(join(dir, "dist/assets"));
  let jsBytes = 0;
  // Detects a bundle that holds mediabunny twice.
  const chunkBytes = {};
  const mediabunnyCopies = (
    await readdir(join(dir, "node_modules"), { recursive: true })
  )
    .map((path) => path.replaceAll("\\", "/"))
    .filter((path) => /(^|\/)mediabunny\/package\.json$/.test(path));
  for (const file of files.filter((f) => f.endsWith(".js"))) {
    const bytes = await readFile(join(dir, "dist/assets", file));
    jsBytes += bytes.length;
    chunkBytes[file] = bytes.length;
    if (/\/packages\/|node:fs|@alpha2-sh\/node/.test(bytes.toString()))
      throw Error("Private path leaked into bundle: " + file);
  }
  server = createServer(async (req, res) => {
    try {
      res.setHeader("Cross-Origin-Opener-Policy", "same-origin");
      res.setHeader("Cross-Origin-Embedder-Policy", "require-corp");
      const pathname = new URL(req.url ?? "/", "http://localhost").pathname;
      if (pathname === "/__probe") {
        res.setHeader("Content-Type", "text/html; charset=utf-8");
        res.end(probePage());
        return;
      }
      const path = pathname.replace(/^\/editor\/?/, "") || "index.html";
      res.setHeader(
        "Content-Type",
        {
          ".html": "text/html",
          ".js": "text/javascript",
          ".wasm": "application/wasm",
        }[extname(path)] ?? "application/octet-stream",
      );
      res.end(await readFile(join(dir, "dist", path)));
    } catch (e) {
      res.statusCode = 404;
      res.end(String(e));
    }
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const { port } = /** @type {import("node:net").AddressInfo} */ (
    server.address()
  );
  try {
    session = await openBrowserSession(pageBrowser);
  } catch (error) {
    process.stdout.write(`FAIL browser could not start: ${error.message}\n`);
    process.exit(1);
  }
  await probeRun("editor-package", pageBrowser, {
    session,
    url: `http://127.0.0.1:${port}/__probe`,
  });
  const ensureSession = async () => {
    if (session === null || session.tainted) {
      await session?.close();
      session = await openBrowserSession(pageBrowser);
    }
    return session;
  };
  const reportPage = (name, ok, detail, started) => {
    const timing = harnessTiming(performance.now() - started);
    if (ok) {
      process.stdout.write(`ok ${name}${timing}\n`);
    } else {
      const reason =
        typeof detail === "string"
          ? detail
          : (detail?.error ?? JSON.stringify(detail));
      process.stdout.write(`FAIL ${name}: ${reason}${timing}\n`);
    }
  };
  const openPage = async (name, query, autoReport = true) => {
    const started = performance.now();
    const url = `http://127.0.0.1:${port}/editor/?test${query ? `&${query}` : ""}`;
    try {
      const encoded = await (
        await ensureSession()
      ).runPage(url, { timeoutMs: 120000 });
      const data = JSON.parse(decodeURIComponent(encoded));
      if (autoReport) reportPage(name, data.ok === true, data, started);
      return { data, started };
    } catch (error) {
      reportPage(name, false, error?.message ?? String(error), started);
      throw error;
    }
  };
  const { data: browser, started: browserStarted } = await openPage(
    "browser",
    "",
    false,
  );
  console.log(
    `editor preview renderer: ${browser.rendererBackend ?? "unknown"}; the 1080p decode: ${JSON.stringify(browser.fullHdDecode ?? null)}`,
  );
  // A browser that loses WebGPU on presenting: a failure only when presentation is required.
  let presentation;
  if (
    browser.ok &&
    (browser.previewRecoveries > 0 || browser.playWithoutAudioRecoveries > 0)
  ) {
    try {
      recordSkip({
        suite: "editor-package",
        test: "browser",
        capability: "webgpu-present",
        reason: `the preview lost its GPU and was made again (${browser.previewRecoveries} recoveries, ${browser.playWithoutAudioRecoveries} during playback without audio)`,
      });
    } catch (error) {
      presentation = error.message;
    }
  }
  reportPage(
    "browser",
    browser.ok && presentation === undefined,
    presentation ?? browser,
    browserStarted,
  );
  const { data: fallback } = await openPage("fallback", "fallback");
  const { data: contextLoss } = await openPage("contextLoss", "context-loss");
  const { data: noGpu, started: noGpuStarted } = await openPage(
    "noGpu",
    "gpu=none",
    false,
  );
  // A retry is a failure unless every earlier attempt stalled in a virtual machine's encoder.
  let noGpuOk = noGpu.ok;
  const stalls = (noGpu.retriedAfter ?? []).map(virtualMachineEncoderStall);
  if (
    !noGpuOk &&
    noGpu.exported &&
    stalls.length > 0 &&
    stalls.every((stall) => stall !== null)
  ) {
    try {
      recordSkip({
        suite: "editor-package",
        test: "noGpu single attempt",
        capability: "webcodecs-video",
        reason: `the export was retried: ${stalls[0]}`,
      });
      noGpuOk = true;
    } catch (error) {
      noGpu.required = error.message;
    }
  }
  reportPage("noGpu", noGpuOk, noGpu, noGpuStarted);
  const { data: incompleteGraph } = await openPage(
    "incompleteGraph",
    "incomplete-graph",
  );
  const { data: extensions } = await openPage("extensions", "extensions");
  const { data: webkitStorage } = await openPage(
    "webkitStorage",
    "export=webkit-storage",
  );
  const { data: noAudioEncoder } = await openPage(
    "noAudioEncoder",
    "export=no-audio-encoder",
  );
  const { data: noCreateWritable } = await openPage(
    "noCreateWritable",
    "export=no-create-writable",
  );
  const { data: proxyInMemory, started: proxyInMemoryStarted } = await openPage(
    "proxyInMemory",
    "proxy=no-create-writable",
    false,
  );
  let proxyInMemoryOk = proxyInMemory.ok;
  const decoderLosses = (proxyInMemory.reported ?? []).map(
    virtualMachineWorkerDecoder,
  );
  if (
    !proxyInMemoryOk &&
    proxyInMemory.status?.available === true &&
    decoderLosses.length > 0 &&
    decoderLosses.every((loss) => loss !== null)
  ) {
    try {
      recordSkip({
        suite: "editor-package",
        test: "proxyInMemory preview worker",
        capability: "webcodecs-video",
        reason: decoderLosses[0],
      });
      proxyInMemoryOk = true;
    } catch (error) {
      proxyInMemory.required = error.message;
    }
  }
  reportPage(
    "proxyInMemory",
    proxyInMemoryOk,
    proxyInMemory,
    proxyInMemoryStarted,
  );
  const { data: noAudioDecoder } = await openPage(
    "noAudioDecoder",
    "import=no-audio-decoder",
  );
  const { data: exactRate } = await openPage("exactRate", "export=exact-rate");
  const { data: exportButton } = await openPage(
    "exportButton",
    "export=button",
  );
  await session?.close();
  session = null;
  const installedEditorManifest = JSON.parse(
    await readFile(
      join(dir, "node_modules/@alpha2-sh/editor/package.json"),
      "utf8",
    ),
  );
  const reactPackageManifest = JSON.parse(
    await readFile(resolve("packages/js/react/package.json"), "utf8"),
  );
  if (
    installedEditorManifest.peerDependencies?.react !== ">=18" ||
    installedEditorManifest.peerDependencies?.react !==
      reactPackageManifest.peerDependencies?.react
  ) {
    throw Error(
      `@alpha2-sh/editor react peerDependency must be ">=18" (got ${JSON.stringify(installedEditorManifest.peerDependencies?.react)})`,
    );
  }
  const react18StubDir = join(dir, "react18-stub");
  await mkdir(react18StubDir, { recursive: true });
  await writeFile(
    join(react18StubDir, "package.json"),
    JSON.stringify({
      name: "react",
      version: "18.3.1",
      type: "module",
      exports: { ".": "./index.js" },
    }),
  );
  await writeFile(
    join(react18StubDir, "index.js"),
    `let currentContext = null;
export function createContext(defaultValue) {
  return { _currentValue: defaultValue, Provider: Symbol("Provider") };
}
export function createElement(type, props, ...children) {
  return { type, props, children };
}
export function useContext(ctx) {
  return currentContext ?? ctx._currentValue;
}
export function useEffect() {}
export function useRef(initial) {
  return { current: initial };
}
export function useSyncExternalStore(_subscribe, getSnapshot) {
  return getSnapshot();
}
export function __withProvider(value, fn) {
  const prev = currentContext;
  currentContext = value;
  try {
    return fn();
  } finally {
    currentContext = prev;
  }
}
`,
  );
  npm([
    "install",
    "--ignore-scripts",
    "--prefer-offline",
    "--no-audit",
    "--no-fund",
    react18StubDir,
  ]);
  npm(["ls", "--all"]);
  run(process.execPath, [
    "--input-type=module",
    "-e",
    `import * as React from 'react';import {createEditor} from '@alpha2-sh/editor';import {EditorProvider,useEditorSelector} from '@alpha2-sh/editor/react';const editor=createEditor();const el=EditorProvider({editor,children:null});if(!el||el.props.value!==editor)throw Error('React 18 EditorProvider');const name=React.__withProvider(editor,()=>useEditorSelector(s=>s.document.project.name));if(!name.includes('Untitled')||editor.disposed)throw Error('React 18 selector contract');await editor.dispose();`,
  ]);
  npm([
    "install",
    "--ignore-scripts",
    "--prefer-offline",
    "--no-audit",
    "--no-fund",
    "react@19.3.0",
    "react-dom@19.3.0",
    "@types/react@19.3.0",
    "@types/react-dom@19.3.0",
  ]);
  await writeFile(
    join(dir, "react-consumer.tsx"),
    `import {createEditor} from '@alpha2-sh/editor';
import {EditorProvider, EditorPreview, useEditorSelector} from '@alpha2-sh/editor/react';
import {createBrowserBridge} from '@alpha2-sh/editor/browser';
const editor=createEditor(); const bridge=createBrowserBridge({editor});
function Selected(){return <span>{useEditorSelector(s=>s.document.project.name)}</span>}
export const app=<EditorProvider editor={editor}><Selected/><EditorPreview bridge={bridge}/></EditorProvider>;
`,
  );
  await typecheck("react-consumer.tsx", { jsx: "react-jsx" });
  run(process.execPath, [
    "--input-type=module",
    "-e",
    `import {createElement} from 'react';import {renderToString} from 'react-dom/server';import {createEditor} from '@alpha2-sh/editor';import {EditorProvider,useEditorSelector} from '@alpha2-sh/editor/react';const editor=createEditor();function Probe(){return createElement('span',null,useEditorSelector(s=>s.document.project.name))}const result=renderToString(createElement(EditorProvider,{editor},createElement(Probe)));if(!result.includes('Untitled')||editor.disposed)throw Error('React public contract');await editor.dispose();`,
  ]);
  const result = {
    ok:
      browser.ok &&
      fallback.ok &&
      contextLoss.ok &&
      noGpuOk &&
      incompleteGraph.ok &&
      extensions.ok &&
      webkitStorage.ok &&
      noAudioEncoder.ok &&
      noCreateWritable.ok &&
      proxyInMemoryOk &&
      noAudioDecoder.ok &&
      exactRate.ok &&
      exportButton.ok &&
      mediabunnyCopies.length === 1 &&
      presentation === undefined,
    ...(presentation === undefined ? {} : { presentation }),
    runner: pageBrowser.name,
    base: "/editor/",
    installedFromTarballs: true,
    rootWithoutDOM: true,
    react18PeerCompatible: true,
    reactPublicEntrypoint: true,
    typecheck: true,
    javascriptBytes: jsBytes,
    chunkBytes,
    mediabunnyCopies,
    browser,
    fallback,
    contextLoss,
    noGpu,
    incompleteGraph,
    extensions,
    webkitStorage,
    noAudioEncoder,
    noCreateWritable,
    proxyInMemory,
    noAudioDecoder,
    exactRate,
    exportButton,
  };
  await mkdir("target/editor-reports", { recursive: true });
  await writeFile(
    "target/editor-reports/package.json",
    JSON.stringify(result, null, 2) + "\n",
  );
  console.log(result);
  if (!result.ok) {
    console.log(build);
    process.exitCode = 1;
  }
} finally {
  await session?.close();
  server?.close();
  await rm(dir, { recursive: true, force: true });
}
