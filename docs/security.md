# Security

What alpha2 treats as hostile, what it bounds, and what a deployment must contain itself. alpha2 has no security layer of its own: what a caller can reach is what each entry point takes, and it runs with the rights of its host process. See [SECURITY.md](../SECURITY.md) for vulnerability reporting.

## Who decides what

| Party | Examples | Trusted with |
| --- | --- | --- |
| Operator | Whoever starts `alpha2-host` (a service start command, or an app via Node or Python clients), the page loading the browser package, or the app linking the mobile library | Everything the process can do: files, network, environment, and flags |
| Request sender | The program writing protocol requests, or a caller of a client API | Paths on the host file system and `https:` media URLs on operator-listed origins, within what operator flags allow |
| Content | Media files, project documents, compose specs, template data, fonts, SVG, PDF, Lottie, OpenEXR, LaTeX, animated images, captions, runtime effects, plugins | Nothing: alpha2 parses and renders it under the limits below |

A project document names no file and no URL: sources are IDs, and request maps (`assets`, `resources`, etc.) bind each ID to a file path or `https:` URL. Every surface preserves this boundary.

## Path and network containment

### Request paths

- Every path in a request is opened on the host file system with the host process's rights: `assets`, `proxies`, `frames`, `resources`, `effectAssets`, `fonts`, `output`, `outputs`, each stem's and still's `output`, a proxy's `input` and `outputPath`, and `renderCache.directory`.
- None of these fields has a root directory or allow-list. The only path-confined fields are `plugin.manifest` (`--plugin-root`, default `none`) and `plugin.supplied` (`--plugin-resource-root`, default `none`).
- Values in `assets` or `resources` starting with `https://` are treated as remote URLs; `http://` is refused there, and every other path field refuses URLs.
- A request can read any file the host can read by naming it as media (rendered output and `conform` reports expose existence, size, modification time, stream facts, and SHA-256 when recorded in the project) and can replace any writable regular file when `overwrite` is set. A recorded SHA-256 guards against mix-ups, not against a file made to pass for another: a host does not hash a file again whose identity, length and times are unchanged.
- Compose specs and template data choose media and caption paths, and clients forward compiled `assets` to the host as-is. Services accepting untrusted paths, specs, or template data must validate every path before sending requests (as [the MCP server](#the-mcp-server) does).
- Outputs are written beside their target path and moved into place when complete. Existing files are replaced only with `overwrite` and only if they are regular files; an output that is a request input, or whose temporary files would delete one, is refused.

### Network and plugin policy flags

`alpha2-host` opens no listening socket; it communicates over standard input and output. It accesses the network only to fetch [plugins](host-protocol.md#plugins) (`--plugin-origins`) and read [remote media](host-protocol.md#remote-media) (`--media-origins`), and loads external code only as a native plugin or an environment-named library. `PluginPolicy::DEFAULT` is fail-closed: only the operator sets these flags at startup, and no request can widen them.

| Flag | Values | Default | Behavior |
| --- | --- | --- | --- |
| `--plugins` | `off`, `wasm`, `native` | `wasm` | Request `allow_native` takes effect only under `native`; native artifacts run with host rights in a worker process (`--plugin-isolation process`, default) or in-process (`--plugin-isolation in-process`). |
| `--plugin-origins` | `none`, `manifest`, `<https origins>` | `none` | `none` refuses all network plugin fetches (`PLUGIN_REFUSED`). `manifest` opts into fetching a manifest from any `https:` origin with its files and redirects confined to that same origin. A comma-separated list allows manifests, files, and redirects only on those `https:` origins. |
| `--plugin-root` | `none`, `any`, `<dir>` | `none` | Controls local manifest paths. `none` refuses all local manifests (`PLUGIN_REFUSED`). `<dir>` canonicalizes the manifest and every local artifact or resource it references, confining them to both the canonical manifest directory and canonical `--plugin-root` (rejecting outside-root symlinks and inside-root symlinks that escape either boundary). |
| `--plugin-private-addresses` | `refuse`, `allow` | `refuse` | Under `refuse`, plugin HTTPS fetches apply the `AddressRule` SSRF filter below. |
| `--media-origins` | `none`, `<https origins>` | `none` | Available on `serve`, `export`, and `conform`. `none` refuses every URL (`MEDIA_REFUSED`) before connecting. A comma-separated list requires the URL and every redirect to remain on listed origins. |
| `--media-private-addresses` | `refuse`, `allow` | `refuse` | Under `refuse`, remote media fetches apply the `AddressRule` SSRF filter below. |
| `--plugin-resource-root` | `none`, `any`, `<dir>` | `none` | Controls request-supplied files for plugin resource slots (`plugin.supplied`). `none` refuses all slot fills. `<dir>` requires every supplied file (symlinks resolved) to lie under it. `any` allows any readable host path (a sender can pass any readable file to a wasm plugin and retrieve its bytes; use only for fully trusted senders). |

Additional containment rules:

- Relative local manifest references containing `?` or `#` are rejected (`PLUGIN_LOAD_FAILED`), preventing query/fragment passthrough to the local filesystem while keeping `https:` query/fragment support.
- With the fail-closed defaults (`--plugin-origins none`, `--plugin-root none`, `--plugin-resource-root none`, `--plugin-private-addresses refuse`, `--media-origins none`, `--media-private-addresses refuse`), a request cannot load any remote or local plugin or fetch any remote media.
- When origins or roots are enabled, a sender can make the host probe paths on listed origins (learning whether they answer and, for media, their stream facts) or read manifests under the allowed root.
- Local plugin hash and byte-length mismatch errors (`PLUGIN_HASH_MISMATCH`) do not disclose the local file's actual SHA-256 digest or byte length.

### SSRF and private-address rules

Under `--plugin-private-addresses refuse` and `--media-private-addresses refuse`, HTTPS fetches apply `AddressRule` to the resolved IP addresses used by each connection, refusing any address the public internet does not reach. Let through are only:

- **IPv4** outside the special-purpose blocks: not loopback, private, shared, link-local (including cloud metadata endpoints), 6to4 relay (`192.88.99.0/24`), benchmarking, documentation, multicast, or reserved. An IPv4-mapped IPv6 address counts as its IPv4 address.
- **IPv6** global unicast (`2000::/3`), without the protocol blocks in `2001::/23` (Teredo among them), 6to4 (`2002::/16`), and documentation (`2001:db8::/32`, `3fff::/20`). Everything else is refused, such as loopback, link-local, unique-local, multicast, and NAT64.

Additional network rules:

- Plugin HTTPS fetches enforce 30-second resolve, connect, response-head, and per-read timeouts, plus a 600-second global download timeout.
- Remote media redirects, including cached `301`/`308` permanent redirects (re-checked on lookup with cycle caps), are validated against `--media-origins` before connecting.
- **Proxy**: `https_proxy` or `HTTPS_PROXY`, else `all_proxy` or `ALL_PROXY`, names an `http:` or `https:` proxy for these fetches, except for the hosts in `no_proxy` or `NO_PROXY`; `HTTP_PROXY` is not read. An address of a proxy the host cannot use, such as `socks5:`, fails every fetch. The proxy resolves the origin's name, so `AddressRule` does not see its address; under `refuse` the host itself refuses URLs that name an address that is not let through, in any number form, and `localhost`.

## Cache directory permissions

Private cache directories (such as `ALPHA2_PLUGIN_CACHE` and its `native/` and `compiled/` subdirectories) are created and verified by `alpha2_os::create_private_directory`:

- **Unix**: checks `symlink_metadata`, refuses symlinks and group/other permission bits, enforces mode `0700` owned by the current user, and verifies ancestor directories are not world-writable without the sticky bit.
- **Windows**: applies a protected DACL granting access to the current user, `SYSTEM`, and `Administrators` to the directory and to every missing parent it creates, refuses reparse points, requires the current user as owner (or `Administrators` when the process runs with that group enabled), and refuses an allow ACE granting any write right to anyone else, as well as ACE types it cannot check; deny ACEs are ignored. Existing parents are not examined. A directory refused this way names the SID that can write it; remove that ACE (`icacls <dir> /remove <sid>`) or point the cache elsewhere.
- **macOS native plugin cache**: native plugin copies cached under `native/` are ad-hoc signed with `codesign --force --sign - --identifier <sha256>` and paired with an atomic `.signed-sha256` sidecar whose digest is verified before loading. A host signed with library validation cannot load them; see [Signing the macOS host into an application](native.md#signing-the-macos-host-into-an-application).
- **Compiled wasm modules**: `compiled/` holds machine code that the host runs in its own process, made by a worker that is the host's own program. Its digest finds damage but not tampering, since whoever can write a file can write its digest. Only the directory's permissions protect it: do not share one `ALPHA2_PLUGIN_CACHE` between hosts of different trust.

## Readers

`alpha2-host` reads documents (SVG, PDF, Lottie and LaTeX sources) in reader processes, `alpha2-host source-reader`, and lets a reader read each font file to its end before the host draws with it. When a file ends its reader, the request fails and the host serves on:

| Flag (`serve`, `export`, `conform`) | Default | A file past it |
| --- | --- | --- |
| `--reader-isolation process`, `in-process` | `process` | With `process`, a file that crashes its reader fails its request with `INVALID_INPUT`. With `in-process`, everything is read in the host and none of these walls exists. |
| `--reader-memory-limit <bytes>` | 2 GiB, or half of the usable memory when that is less | `RESOURCE_LIMIT`. At least 64 MiB. |
| `--reader-call-timeout <ms>` | `30000` | `RESOURCE_LIMIT`. The time of one open, one picture or one font, without the time the host needs to answer the reader. |

What the wall is:

- A crash, an abort, a stack overflow, a hang and a runaway allocation end the reader and nothing else. `details.reader` says which ([Host protocol: Readers](host-protocol.md#readers)). A reader that does not start fails the request with `INTERNAL`; nothing is read in the host instead.
- A reader holds one open source. The next source gets it only after the first was closed, if no call of it was cancelled or ended by a limit, and if it holds at most 64 MiB more memory than at first. At most 16 readers live at once, and at most 2 wait for a source.
- The host sends the bytes of a file, of the resources a request supplies for it, and of the request's fonts. It checks every answer before it uses it: sizes, lengths, counts and times.

What it is not:

- No sandbox. A reader is the host's own program with the rights of the host's user. A file that takes over its reader can do what the host can do, so [run the host contained](#running-contained).
- Not around everything. Images, animated images, OpenEXR, image sequences and media are decoded in the host. Text is shaped and drawn in the host: the reader has read every glyph's outline and picture and one line of the font's characters before, but not every text that the font can shape.

## Plugin isolation

- **wasm plugins**: cannot open files, open network connections, or read a clock. They see only the run's frames or audio, `params`, manifest-pinned resources, and request-supplied slot files within `--plugin-resource-root`. Memory and tables stay within limits, emitted data is checked against output limits, and each call ends at its deadline. Because a wasm plugin can consume CPU up to its deadlines and return any data within limits, its output is only as trustworthy as the plugin.
- **Native plugins in a worker process (`--plugin-isolation process`, default)**: run with the host's user rights in a worker process (`alpha2-host plugin-worker`). A crash or hang ends only the worker and its request, not the host. Video frames pass through read-only shared memory containing only those frames, unnamed so other processes cannot open it (on macOS, a random user-private name unlinked before notifying the worker); the host never reads back from that memory. Worker memory is outside the host's own limits (on Linux it stays in the host's cgroup).
- **Native plugins in-process (`--plugin-isolation in-process`)**: load directly into the host process, sharing memory, loaded libraries, and process lifetime with other requests.

### Warm worker pool

When `--plugin-isolation process` and `--plugin-warm-workers on` (the default in `alpha2-host`) are active, idle worker processes are retained in a bounded `WorkerPool` so subsequent runs reuse the loaded native library and GPU driver state without paying per-run initialization cost. Pooling enforces these isolation invariants:

- **Pool key**: idle workers are keyed by `(artifact_sha256, gpu_policy, call_deadline, worker_command)` and never mix different artifacts, GPU policies, call deadlines, or worker commands.
- **Per-run state reset**: after a clean run, the host sends `Reset` before parking the worker, bounded by a 2 s shutdown grace. `Reset` calls `PluginV1::destroy` on the plugin instance and drops per-run `ResourceReader` state, supplied file records, log budgets, and shared-memory frame mappings; the next run starts with a fresh `create` and `begin`. If `Reset` times out or fails, the host kills the worker process tree and discards it instead of parking it.
- **Fail-closed disposal**: any `PLUGIN_TRAPPED`, `PLUGIN_LIMIT`, `CANCELLED`, wire error, or `INVALID_EMIT` kills the worker process tree immediately and never returns it to the pool.
- **Bounded capacity and lifetime**: the pool retains at most 2 idle workers by default with a 60 s idle TTL, evicts the oldest idle worker when full, and drains and terminates all pooled workers on orderly host shutdown or pool drop; on immediate host exit, workers end when the host pipe closes (guarded by parent-exit watching and a Windows kill-on-close job).
- **Per-run process disposal for multi-tenant isolation**: pass `--max-requests 1` (which automatically sets `--plugin-warm-workers off`) or `--plugin-warm-workers off` to guarantee a fresh worker process per run and immediate disposal when each run ends. Use this when serving mutually untrusted tenants or untrusted native plugins.

## Runtime effects

Runtime effects are WGSL shaders executed on the GPU. The engine validates definition size, code rules, allowed calls, and a cost model, but not the sender's identity, and the GPU driver's shader compiler compiles the shader. A host accepting requests from untrusted users must decide who may submit effect definitions.

## Process sharing and containment

### Shared host processes

`alpha2-host` runs one request at a time by default (`--max-running 1`) and serves up to 100,000 requests (`--max-requests`) before draining. Requests served by the same host share its process: memory, GPU device and driver, disk caches, what it measured of local files ([`conform`](host-protocol.md#conform)), and (under `--plugin-isolation in-process`) loaded native plugin libraries. A fault triggered by one request in a decoder, driver, or in-process native plugin can reach data from subsequent requests (or concurrent requests when `--max-running > 1`).

- Route requests from mutually untrusted tenants to separate host processes (one host per tenant).
- Route untrusted external input to a disposable process: `alpha2-host serve --max-running 1 --max-requests 1`. For FFmpeg decoders, process disposal is the only containment boundary. Such a host also keeps no reader for a next source.
- The Node and Python clients reuse host processes across requests and pass only plugin, media and reader flags. For per-tenant or per-request isolation, create a client per tenant and call `close()` after each job, or run `serve` directly.

### Running contained

Decoders, font shaping, and the GPU driver run in the host process, and [readers](#readers) in processes of their own, all with the host's rights. For untrusted input:

- Run the host as a dedicated user or in a container with read-only inputs and a single writable directory for outputs (plus the render cache, `ALPHA2_PLUGIN_CACHE` if used, and the temporary directory). Restrict write permissions on both caches to that user so other users cannot plant entries.
- Grant no network access unless fetching plugins or remote media, and then allow only `--plugin-origins` and `--media-origins`.
- Set a process memory limit (a cgroup on Linux, a job object on Windows). The host reads it to size budgets, stops exports on exhaustion, and drains past `--max-memory-share`. Readers count toward a cgroup's limit beside the host, each up to `--reader-memory-limit`. Avoid `ulimit -v`, which turns exhaustion into an abort.
- Enforce your own wall-clock deadline per request and cancel it (`cancel`, or client `signal`/`cancel`). The host has no per-request wall-clock limit: it fails a request stuck in one step for three times the stall limit, `3 * (10 s + ALPHA2_GPU_TIMEOUT_MS)` (120 seconds by default), and retires, but a step that keeps making progress runs indefinitely.
- For GPU rendering in containers, mount the GPU device: `/dev/dri/renderD*` on Linux for Mesa Vulkan/GL, or the NVIDIA Container Toolkit device and driver libraries (hardware decode and encode use the same devices). Without a GPU, `ALPHA2_RENDERER=cpu` (`--renderer cpu` for `export`) renders on the CPU and opens no graphics driver; plugin GPU access is switched off with `--plugin-gpu off` (the default `--plugins wasm` mode and `--plugins off` also open no graphics driver).
- Start with a clean environment containing only explicit variables. Environment variables control loaded libraries (`ALPHA2_OPENH264_LIBRARY`, `ALPHA2_OPENH264_UNVERIFIED`, `ALPHA2_DXC_PATH`), caches (`ALPHA2_PLUGIN_CACHE`, `ALPHA2_HOST_CACHE_DIR`), renderer/adapter/decode modes, budgets, and capture hooks (`ALPHA2_EXPORT_FRAMES_Y4M`, `ALPHA2_EXPORT_TRACE`); [Native: Environment variables](native.md#environment-variables) lists every variable. The export fault-injection hooks exist only in hosts built with the `test-hooks` feature, which releases are not.

## Media decoders

- Sources open only with supported containers and a fixed allow-list of FFmpeg decoders (`capabilities.decode.sourceDecoders`; see [`docs/native.md`](native.md#which-decoders-a-source-may-use)). Other video codecs conform as `unsupported`, and other audio tracks are omitted.
- FFmpeg opens local files only through its `file` protocol and listed demuxers (none of which open other files); remote sources reach FFmpeg only through the host's range reader, and all other opens are refused.
- `alpha2-host --allow-every-decoder` lifts the decoder allow-list for the entire process; no request can set it.
- FFmpeg parsers still run by codec ID inside demuxers regardless of the decoder list, and every decoder runs in C on file bytes.

## Bounded and unbounded work

### Bounded limits

Each boundary below fails with a typed error before or while performing work:

- **Protocol frames**: 128 MiB request header, 64 MiB project, 256 MiB attachments ([Messages](host-protocol.md#messages)).
- **Project documents**: list count limits (`maxItems` in [`schema/project.v1.schema.json`](../schema/project.v1.schema.json); constants in `schema/project-limits.v1.json`), IDs and the names a document gives parameters, inputs and controls of at most 256 bytes, bounded layout and text values, and a validator bounded by those counts.
- **Compiled compositions**: one project's compositions hold at most 256 MiB of settings once their groups are inlined. Past that no composition is drawn.
- **Compose templates**: one binding makes at most 100,000 values, and nests arrays, objects and directives at most 127 deep once its templates are expanded, as deep as a document's text may.
- **Captions from words**: 65,536 cues and 200,000 mapped words a track, and 400,000 mapped words a project (`MAX_PROJECT_DERIVED_WORDS`), where tracks that ask for the same cues count once.
- **Dashed strokes**: 100,000 dashes in one stroke and 200,000 in one picture; a stroke past either, or with a pattern shorter than half a pixel, is drawn as an even stroke.
- **Extension sources** (SVG, PDF, Lottie, OpenEXR, LaTeX, animated images, image sequences): cost budgets in [`crates/extensions/README.md`](../crates/extensions/README.md#source-limits), shared by native hosts and the browser module. On `alpha2-host` a [reader](#readers) adds a limit of memory and of time to documents.
- **Files read whole** (provider source files, font files, effect resources such as `.cube` LUTs): a regular file of at most 256 MiB each, and font files of at most 1 GiB together. A device, a named pipe or a directory is refused before it is read, a longer file from its length, and a file that grows stops at the limit.
- **Mobile stills** (PNG, JPEG, WebP on iOS and Android): a file over 576 MiB (the frame pixel limit in 16-bit RGBA, plus one eighth) is refused before it is read; the probe reads only headers and at most 64 KiB of Exif, walking at most 65,536 chunks or segments, without reading image data. An image sequence's first frame is read up to the 256 MiB provider limit, as on the desktop host.
- **Fonts**: validated on registration (at most 256 faces per collection, cycle/expansion checks on composite glyphs, 65,536 charstring steps per CFF or CFF2 glyph, color glyph paint graph budgets, color glyph lists sorted by glyph) with fixed budgets on outline, painting, and bitmap sinks, and 2^29 drawing steps for all letters and strokes of a text together (in proportion to a picture larger than 1920x1080, at most 2^31). On `alpha2-host` a [reader](#readers) reads each font file whole first, within its memory and time.
- **Diagnose**: recoveries, diagnostics and fixes are capped and their cost is linear in the document ([Diagnostics: Limits](diagnostics.md#limits)).
- **Caption files**: cue and word count limits, and file size capped at the project document limit.
- **Runtime effects**: definition size, code rules, allowed calls, and a cost model.
- **wasm plugins**: one feature set for native and browser loaders ([Plugin ABI: Trust](plugin-abi.md#trust)), one memory up to `--plugin-memory-limit` (1 GiB default, 2 GiB max), 1,048,576 table elements, `--plugin-call-timeout` per call, output data limits, and pinned size/hash checks on plugin files. A module is compiled in a worker process with a memory limit of at most 2 GiB and a deadline of five minutes or the call timeout, except with `--plugin-isolation in-process`.
- **Native plugins in a worker**: `--plugin-call-timeout` per call (enforced by killing the worker and its child processes) and output data limits.
- **Render cache**: disk quota (4 GiB by default).

### Unbounded work

Operators must contain these with process and OS limits:

- Request wall-clock duration, output size, and disk consumption.
- FFmpeg decoders and parsers on file bytes.
- PDF interpreter execution (font programs, shadings, functions) and its image codecs, outside a [reader](#readers): in the browser, in the mobile library and with `--reader-isolation in-process`.
- GPU driver shader compilation, variable font point deltas (`gvar`), and text shaping (`GSUB` and `GPOS` lookups).
- Native plugin memory (or all behavior of an in-process native plugin).
- Long-running extension provider calls outside a reader. One that decodes an animated image or a sequence stops for a cancel between two steps; a document read in the host's own process does not, and only the stall report catches it.

### Operator-only diagnostics

Error messages, `failure.diagnostics`, response `details`, `capabilities` (GPU adapter, driver, OS version), and client standard error tails contain host file paths and system details. Plugin URLs strip user info, query, and fragment, but file paths remain. Expose these only to operators, not to untrusted request senders.

## The MCP server

- `python -m alpha2 mcp` reads and writes only under its roots: the working directory or each `--root DIR` (covering spec, template, and project files, media and caption files named by a spec, and outputs, with symlinks resolved).
- Symlinks as outputs are refused, and `render_frame` writes only `.png` files.
- File arguments must be regular files no larger than the project document limit.
- `--read-only` omits writing tools; `--max-seconds` and `--max-pixels` bound each render call.
- `--templates` directories and `--font` files are operator-chosen and read at startup without root checks.
- The server runs `alpha2-host` with default flags, so all `alpha2-host` security rules apply.

## Clients and installers

- `npx @alpha2-sh/node install` and `python -m alpha2 install` verify downloaded release archives against the SHA-256 pinned in the published package (preventing mirror substitution); source checkouts without a pin verify against the release's `checksums.sha256`. Archive extraction refuses absolute paths, `..`, and links escaping the target directory.
- OpenH264 installation verifies both Cisco's download archive and the extracted library against pinned SHA-256 digests.
- The Python package's in-process calls (validation, compose, edit operations, text measurement) run engine code in the Python process. Panics raise `Alpha2InternalError`; aborts (allocation failure, stack overflow) terminate the process.

## Browsers

- The browser package fetches nothing on its own. It instantiates wasm from page-supplied URLs; only plugin files are checked against pinned hashes (`loadPlugin`), with `loadPlugin`'s `fetch` option controlling retrieval.
- SVG, Lottie, and image sequence sources reference external files by locator. The editor resolves a locator only from the files the page gave with the import (`resources`, `importSequence`) and fetches nothing a document names. A page that uses `alpha2/extensions` itself resolves them with its own `ResourceReader`: one that fetches arbitrary URLs exposes any URL the page can reach.
- A trap or stack overflow in an extension provider restarts its wasm module and invalidates previously opened sources from it. Run provider calls in a worker with a deadline (as the editor's import does).
- wasm plugin memory is capped (`memoryBytes`, 1 GiB default; a trap after a refused growth is `PLUGIN_LIMIT`), but the loader sets no call deadline; run extractions in a terminable worker.
- Runtime effects compile and run on the user's GPU through browser and engine checks.
- `@alpha2-sh/editor` stores proxies in the origin's private file system (`alpha2-proxies`), keyed by the original's SHA-256 and shared across all projects and users on that origin. Multi-account apps on one origin should clear them on sign-out (`removeKeptProxies` from `@alpha2-sh/editor/browser` or the bridge's `removeProxies`) and check the `inUse` list of the answer: another open page or a running export keeps its proxies until they are removed again. Export files in origin private storage are deleted by `release()`.

## Mobile apps

The mobile library (a preview in this release) runs all decoders, document parsers, fonts, effects, and plugins in the app's process: an abort terminates the app, with no process containment. All paths are passed by the app within its sandbox. In builds with the `plugins` feature, plugins must be bundled with the app (`https:` URLs in bundled manifests are refused): `Plugin.load` runs only the sandboxed wasm artifact (refusing native-only plugins), while `Plugin.loadBundled` runs a bundled native plugin in-process (Android `cdylib` verified by SHA-256 or iOS statically linked `staticlib`, falling back to wasm when unavailable). See [Mobile API: Derived media and bundled plugins](mobile.md#derived-media-and-bundled-plugins) and [Plugin ABI: Mobile apps](plugin-abi.md#mobile-apps).
