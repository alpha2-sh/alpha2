# Host protocol

`alpha2-host serve` reads requests on standard input and writes responses on standard output. Programs in any language can drive it directly; Node.js programs use `@alpha2-sh/node` instead. This document specifies protocol version 2. See [`native.md`](native.md) for how to obtain `alpha2-host`.

## Messages

Every message in both directions is a binary-framed record:

| Bytes | Content |
| --- | --- |
| 4 | Header length (little-endian `u32`) |
| 4 | Total attachments length (little-endian `u32`) |
| `header length` | UTF-8 JSON object with `"protocolVersion": 2` |
| `attachments length` | Raw attachment bytes, concatenated in order |

- Frames with attachments list them in the header as `"attachments": [{"type": "<media type>", "bytes": <length>}, ...]`, whose lengths sum to the attachments length. Readers locate the next frame from the two length fields alone, allowing unreadable frames to be skipped whole. Header text is unescaped UTF-8.
- Before its first frame, the host writes the 8-byte magic header `89 41 32 48 4F 53 54 0A` (`\x89A2HOST\n`) and redirects any subsequent library stdout writes to stderr. Clients scan past those 8 bytes and retain earlier output as diagnostics. Standard error carries human-readable diagnostics, never protocol frames.
- The first frame sent by the host (before reading stdin) is its `ready` state: `{"protocolVersion":2,"type":"state","state":"ready","reason":"started","details":{...}}`. `@alpha2-sh/node` and the Python client abort startup after 30 seconds with `HOST_START_TIMEOUT` (including `stderr`) if nothing arrives (for example, due to macOS Gatekeeper, antivirus scanning, Windows App Control, or a stopped process). If a host exits with `SIGKILL` while its Linux cgroup v2 `memory.events` `oom_kill` count increases, both clients report `HOST_OOM_KILLED`.

A request requires a non-empty string `requestId` and an `operation` (`capabilities`, `conform`, `export`, `still`, `compose`, `edit`, `diagnose`, `extract`, `processPlugin`, `proxy`, `cancel`, or `status`). Clients running an extractor also send `extract.ack` (see [`extract`](#extract)).

```json
{"protocolVersion":2,"requestId":"1","operation":"capabilities"}
```

The host answers each request with one response carrying its `requestId` and `hostState` (evaluated after the request ends; see [Host state](#host-state)):

```json
{"protocolVersion":2,"requestId":"1","ok":true,"result":{...},"hostState":"ready"}
{"protocolVersion":2,"requestId":"1","ok":false,"error":{"code":"INVALID_INPUT","message":"..."},"hostState":"ready"}
```

### Framing, concurrency, and limits

- Requests may be pipelined. Match responses by `requestId` and keep IDs unique (the host does not reject reused IDs). Unreadable requests without a usable `requestId` are answered with `"requestId": "unknown"`.
- Unknown fields on any operation are refused with `INVALID_REQUEST`.
- Drain stdout and stderr while writing requests; a full pipe blocks the host. When the client does not read a frame for the single-step stall limit (120 seconds by default; time the machine sleeps does not count), the host stops its running requests and ends with exit code `1`. Unanswered requests are lost.
- Request limits: header <= 128 MiB, `project` <= 64 MiB, attachments <= 256 MiB. No request or acknowledgement accepts attachments: a request with attachments returns `INVALID_REQUEST`, and an `extract.ack` with attachments fails its running extraction with `INVALID_REQUEST` (an ack for no running extraction is dropped).
- Response limits: header <= 256 MiB (`MAX_RESPONSE_HEADER_BYTES`). Oversized responses fail with `RESOURCE_LIMIT` (`details`: `{ "headerBytes", "limit" }`) while the host keeps serving. Responses may carry binary attachments (such as a [`still`](#still) without `output`).
- `--max-running <count>` (default `1`) sets concurrent request threads sharing one GPU device; responses arrive in completion order. Higher counts do not divide budgets or codec threads (the renderer result cache sums running budgets), and GPU timing counters (`gpuSubmissions`, `gpuRenderMsPerFrame`, `gpuPackMsPerFrame`, `pipelineCompileMs`) span concurrent GPU work.
- Concurrent requests leave the renderer cache and pools intact; once the last running request ends, the host releases them. Requests past `--max-running` wait. A smaller export can also wait for the running requests on [a shared NVIDIA GPU](native.md#hosts-that-share-an-nvidia-gpu-linux). A request whose runtime effect `id`@`version` or effect resource ID conflicts with a running request waits until that request ends or the waiting request is cancelled (`CANCELLED`, also when the host terminates or retires); it holds none of its own definitions while it waits. Identical definitions are shared. The export memory watchdog stops the newest export first.

### Progress, stalls, fatal errors, and exit codes

- **Progress frames**: during `export` and [`proxy`](#proxy), the host emits `{"protocolVersion":2,"type":"progress","requestId":"...","phase":"frames","completed":12,"total":30}`. `phase` is `frames` while encoding video, `finalizing` during drain/mux/publish, or `samples` (samples per channel) when `includeVideo: false`. A video export with `stems` reports `samples` while the stems are mixed, then `frames` from 0. An export with a `loudness` target reports `loudness` (samples per channel) while it measures the mix, before the phases that write. A frame with `"restarted": true` and `completed: 0` indicates fallback from GPU-resident encode to readback (`gpuOutputPathFallback` in the result). An export finishes only when its response arrives.
- **Fatal startup errors**: if the host cannot initialize its GPU device (or hardware decode device under `hardware-required`) on the first request needing it, or receives an invalid setting (`ALPHA2_VIDEO_DECODE` after `ready`, `ALPHA2_RENDERER`, or an unmatched `ALPHA2_GPU_ADAPTER` at first GPU request), it emits `{"protocolVersion":2,"type":"fatal","error":{...}}` and exits without answering pending requests. Making the device is bounded by the single-step stall limit: a device not made within it is `fatal` `GPU_INIT_FAILED`. `conform`, `compose`, `edit`, `diagnose`, and audio-only `export` (`includeVideo: false`) do not need a GPU, and neither does refusing a request the host cannot read (`INVALID_REQUEST`).
- **Device loss and stuck threads**: on `device-lost` or `threads-abandoned`, the host enters `draining`, answers queued unstarted requests with `HOST_RETIRING`, stops running requests (`details.hostRetiring`, see [Stopped requests](#stopped-requests)), and exits once every request is answered, at the latest after the stall limit + 5 seconds.
- **Single-step stalls**: if a request thread stays in one step for 3x the stall limit, `3 * (10 s + ALPHA2_GPU_TIMEOUT_MS)` (120 seconds by default), the host answers with the step's code (`DECODE_STALLED` for media/conform/audio/loudness reads, `GPU_TIMEOUT` for render/readback, `ENCODE_STALLED` for encoder probe/open/encode/publish, `PLUGIN_LIMIT` for in-process native plugins, `INTERNAL` otherwise), includes a `failure` report for exports, and retires as `threads-abandoned`. Client waits (`extract`, or a client that does not read), bounded plugin calls (wasm or worker-isolated native) and calls into a [reader](#readers), which has its own limit, do not count; the files the host reads for a reader do.
- **Standard input close/error**: stdin EOF finishes all read requests and exits cleanly. A stdin read error emits `fatal` (`IO_ERROR`) once running requests finish; requests written after the error receive no response. Clients that may cancel keep stdin open until the response arrives.

| Exit code | Meaning |
| --- | --- |
| `0` | Drained cleanly or stdin reached EOF |
| `70` | `fatal` with `GPU_INIT_FAILED` |
| `1` | Any other `fatal`, retirement after `device-lost` / `threads-abandoned`, or a client that stopped reading |
| Signal status | Exited due to a termination signal (see [Canceling](#canceling)) |
| `101` | Uncaught defect outside any request |

## Host state

A host is either `ready` (accepting requests) or `draining` (accepting none and about to exit). It emits a `state` frame on startup, on every transition, and when it lost a capability (below):

```json
{"protocolVersion":2,"type":"state","state":"draining","reason":"memory","details":{...}}
```

After each request, the host checks its soft limits configured by `serve` flags (`0` disables a limit). Process-wide limits (`memory`, `memory-growth`, `handles`) are checked only when no request is running:

| Reason | Flag | Default | Drains when |
| --- | --- | --- | --- |
| `memory` | `--max-memory-share <fraction>` | `0.5` | Footprint (`RssAnon + RssShmem` on Linux, physical footprint on macOS, private bytes on Windows) exceeds this share of usable memory (minimum of cgroup/job limit and physical RAM) |
| `memory-growth` | `--max-memory-growth <bytes>` | 1 GiB | Footprint grows by more than this above baseline (captured at first idle response, and recaptured at first idle response after the first renderer initialization) |
| `requests` | `--max-requests <count>` | `100000` | Answered request count reaches this limit |
| `handles` | `--max-handles <count>` | `4096` (capped at half the open-file limit on Linux/macOS) | Open file descriptors (Linux/macOS) or kernel handles (Windows) exceed this limit |
| `idle` | `--idle-timeout <ms>` | `120000` | No request ran for this duration |

Unconditional drain reasons: `device-lost`, `threads-abandoned`, `terminating`, `input-closed`, `defect` (after a request panicked) and `replaced` (the host's file is another version by now, so its reader processes no longer match it). With the last two, running requests finish and new ones go to a fresh host.

- Soft limits are checked between requests; during an export, the memory watchdog still enforces memory exhaustion.
- Plugin worker memory is outside host limits and export budgets and returns to the OS when the worker exits. Shared video-frame memory (one frame per video plugin run, e.g. 8 MiB at 1920x1080 RGBA) counts toward host RSS (and Linux `RssShmem`) until the run ends.
- Reader memory is outside host limits and export budgets too, bounded by `--reader-memory-limit` for each [reader](#readers).
- The response that triggers draining carries `"hostState": "draining"` after the `state` frame (concurrent responses may carry `"hostState": "draining"` before the `state` frame arrives). Requests read while `draining`, or queued when draining starts, are answered `HOST_RETIRING` without running.
- A host that lost a capability since its last `state` frame (a hardware encoder whose test did not end in time, a GPU whose new device was not made or offers less than the one before, or a render cache directory with a stuck filesystem) sends `{"state":"ready","reason":"degraded"}` before its next answer, with every loss so far in `details.degradations`. It stays `ready` and never drains for a loss: only a client knows whether a new host already lost the same ([Keeping hosts](#keeping-hosts)).
- A draining host waits indefinitely for running requests, then exits once idle and either stdin closes or 5 seconds elapse. For `device-lost` and `threads-abandoned`, it answers queued requests, stops running ones (`details.hostRetiring`), and exits once every request is answered, at the latest after the stall limit + 5 seconds.

`details` is observational and may add fields; only `hostVersion` is for client compatibility checks ([Releases](#releases)):

| Field | Description |
| --- | --- |
| `hostVersion` | Release version (e.g. `0.7.0`); clients refuse mismatches or missing values with `HOST_VERSION_MISMATCH` |
| `projectSchemaVersion` | Project `schema_version` supported by this host |
| `activity` | `idle` or `busy` |
| `runningRequests` | Count of currently executing requests |
| `requestsServed` | Total requests answered so far |
| `memory` | `{ "residentBytes", "footprintBytes", "baselineBytes", "capacityBytes" }` (`null` where unknown; `baselineBytes` is `null` until captured) |
| `openHandles` | Open file descriptors or kernel handles (`null` where unknown) |
| `renderer` | `gpu`, `cpu`, or `null` before renderer initialization |
| `rendererFallback` | Reason `auto` chose CPU rendering, if applicable |
| `hardwareDecodeFallback` | Reason `auto` decode fell back to software, if applicable |
| `degradations` | Capabilities lost by this process that a new process may have again: `{ "kind", "name", "on", "reason" }`. `kind` is `encoder` (`name` is the FFmpeg encoder, `on` the GPU), `gpu` (`name` is the adapter, `on` is `null`) or `render-cache` (`name` is the directory, `on` is `null`); `kind`, `name` and `on` identify a loss, `reason` is for people |
| `limits` | `{ "maxMemoryShare", "maxMemoryGrowthBytes", "maxRequests", "maxHandles", "idleTimeoutMs" }` (`null` if disabled) |

### Stopped requests

On `device-lost` or `threads-abandoned`, the host stops every running request. Each answer to a request it stopped carries `details.hostRetiring` (the drain reason) beside its other `details`, and its code depends on what the caller already holds:

| Request | Code |
| --- | --- |
| Not started, or stopped before it published any output | `HOST_RETIRING`; the message says it left no output |
| `extract` stopped by the retirement | `GPU_DEVICE_LOST` (`device-lost`) or `HOST_STALLED` (`threads-abandoned`) |
| `export` stopped by the retirement | `GPU_DEVICE_LOST` or `HOST_STALLED`; `failure.hostCode` is that code, `failure.code` and `failure.resource` are `DEVICE_LOST`/`gpu` or `HOST_EXITED`/`unknown` |
| `export` or `extract` that failed for its own reason | Its own code, without `details.hostRetiring` |
| `still` or `processPlugin` that published outputs before it stopped | `GPU_DEVICE_LOST` or `HOST_STALLED`; the message and `details.outputsInPlace` list the outputs already in place |

Clients resend only `HOST_RETIRING`.

## `status`

Takes no extra fields and is answered immediately upon receipt (without waiting for running requests, like `cancel`). Returns `{ "state", "reason", "details" }` matching the current host state. Intended for diagnostics and monitoring.

## Releases

The host and all packages (`alpha2`, `@alpha2-sh/node`, `@alpha2-sh/editor`, `@alpha2-sh/react`, and Python `alpha2`) must match the exact same alpha2 release. Prior to 1.0, releases are not cross-compatible; breaking changes are marked **Breaking** in `CHANGELOG.md`.

- The host reports its release in `ready` (`details.hostVersion`) and `capabilities.release`, and its project schema version in `details.projectSchemaVersion` and `capabilities.projectSchemaVersion`. Clients reject mismatched or missing versions with `HOST_VERSION_MISMATCH`.
- `schema_version` stays `1` before 1.0. Because project objects reject unknown fields (`INVALID_INPUT`) and releases do not auto-migrate documents, validate stored projects with `validateProject` or `conform` against the target release.
- `npx @alpha2-sh/node install` and `python -m alpha2 install` cache each release archive in a versioned directory so multiple releases can coexist; each client launches its matching version unless `hostPath` or `ALPHA2_HOST_PATH` overrides it.

## Keeping hosts

Because starting a host incurs process, GPU device, and probe overhead, clients pool and reuse hosts. `@alpha2-sh/node` and the Python client implement these rules:

- Maintain at most `concurrency` hosts, sending one request at a time per host.
- Reject hosts with mismatched/missing `details.hostVersion` or legacy v1 ready lines (`{"protocolVersion":1,"type":"ready"}` from 0.5.x) immediately with `HOST_VERSION_MISMATCH` (non-retryable).
- Dispatch in FIFO order, considering only the oldest waiting request: assign it to an idle `ready` host with matching modes, or start a new host (counted once `ready` arrives). At capacity, close one idle host with different modes, unless a host is already on its way out, and wait for it to exit. Younger requests never jump ahead.
- Keep a starting host whose request is canceled before it was sent; the next request with its modes gets it. The start timeout belongs to the host, so it applies without a request too.
- Take the environment once, when the client is made, and start every host with it. Keep hosts apart by the modes they start with (`ALPHA2_RENDERER` and `ALPHA2_VIDEO_DECODE`), and by whether OpenH264 was installed after they started.
- Stop dispatching to a host once it reports `draining` (via `state` or `hostState`) or exits; close its stdin once idle.
- Replace a host once per loss. When a `state` frame names an entry of `details.degradations` for the first time in the pool, remember it with the number of hosts started so far (those still starting included), stop dispatching to that host and close its stdin once idle; do the same for any other host started by then that names the loss. A host started later that names it again is kept, since a new host does not bring the capability back.
- Resend requests answered `HOST_RETIRING` to another host (up to 3 resends). The host answers it only for requests it did not start or stopped before they published any output; an extraction, a cancelled export, and a `still` or `processPlugin` stopped after publishing outputs answer the retirement's cause instead (see [Stopped requests](#stopped-requests)).
- Send all file paths as absolute paths resolved against the client's working directory (the host resolves relative paths against its own startup directory). Pass `https:` and `file:` plugin manifest URLs and `https://`/`http://` `assets`/`resources` values verbatim (the host handles `https://` and refuses `http://`).
- Never retry a request written in full whose host exits before answering (`HOST_EXITED`, `HOST_OOM_KILLED`, etc.), because side effects such as file writes may have occurred. A message that carries the request's ID proves that the host read it, whatever the write has reported.
- If writing a request fails before completion (or the OS already reports the host process exited; do not write to an exited Windows pipe), resend it to another host within the 3-resend limit. Read exit status from the process handle rather than stdout EOF (child processes can hold stdout open).

No client-side memory checks, health polls, or idle timers are needed.

## `capabilities`

Takes no extra fields. Returns `HostCapabilities` (typed in `@alpha2-sh/node`) describing what the host supports:

| Field | Description |
| --- | --- |
| `status` | `"ready"` |
| `capabilities.release` | Host release version ([Releases](#releases)) |
| `capabilities.projectSchemaVersion` | Supported project `schema_version` |
| `capabilities.gpu` | GPU adapter info, tier, and `gpu.memory.budgetBytes` (DXGI local segment budget, Vulkan `VK_EXT_memory_budget` device-local heaps, or Metal recommended working set; `null` if unavailable). The host caps idle texture pools and default `inFlightBytes` at a quarter of this budget. |
| `capabilities.decode` | Active decode mode, hardware decoders, codecs whose alpha the host keeps (`alpha`: those of `ffv1`, `gif`, `png`, `prores`, `qtrle`, `rawvideo`, `vp8` and `vp9` its FFmpeg decodes, color and alpha at the bit depth of the source), allowed source decoders (`sourceDecoders`), and `everyDecoder` (`true` under `--allow-every-decoder`; see [`native.md`](native.md#which-decoders-a-source-may-use)). |
| `capabilities.encode` | Supported containers (`containers`), video/audio encoders (`video`, `audio`), alpha/10-bit output support (`output`), H.264/OpenH264 status, and GPU-resident encode path info. |
| `capabilities.features` | Feature flags (including `renderer.gpu`, `renderer.cpu`, `effects.runtime`, `output.tenBit`, and `proxyGeneration`: whether the host makes proxies with [`proxy`](#proxy), and the `recipe` it makes them by now). |
| `capabilities.adapters` | Selected GPU adapter, `ALPHA2_GPU_ADAPTER` policy (default `auto`), selection reason, and all evaluated candidates (`null` on CPU renderer; see [`native.md`](native.md#which-gpu-adapter)). |
| `effectCatalog` | Built-in effects, transitions, and generators. |
| `plugins` | Operator plugin policy: `mode` (`off`, `wasm`, `native` from `--plugins`), `slots` (boolean, whether `--plugin-resource-root` is not `none` with plugins enabled), `isolation` (`process` or `in-process` from `--plugin-isolation`), and `gpu` (`{ "allowed", "adapterClass", "backend" }`: `{ "allowed": false, "adapterClass": "none", "backend": "none" }` without probing unless `mode` is `native` and `--plugin-gpu` is not `off`, otherwise reflecting the probed hardware adapter with `adapterClass` one of `discrete`, `apple_unified`, `integrated`, `mobile`, `none` and `backend` one of `vulkan`, `metal`, `dx12`, `none`). |
| `remoteMedia` | Operator remote-media policy: `origins` (`none` or `listed` from `--media-origins`), `privateAddresses` (`refuse` or `allow` from `--media-private-addresses`), and `proxy` (`none`, `used`, or `unusable`: what the [proxy variables](security.md#ssrf-and-private-address-rules) name for `https:` fetches). |
| `readers` | Operator reader policy: `isolation` (`process` or `in-process` from `--reader-isolation`), and one reader's `memoryLimitBytes` and `callTimeoutMs` in force (`null` with `in-process`). |
| `osVersion` (and adapter/FFmpeg versions) | OS version string (e.g., `27.0.1 (26A434)` on macOS, `Ubuntu 22.04.5 LTS, kernel 6.8.0-136-generic` on Linux, `10.0.26300.9711` on Windows) plus adapter and FFmpeg versions. Also present in every result and failure report `environment`. |

## `conform`

Inspects which media each project source would read and reports blocking issues, without rendering or opening a GPU.

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `project` | project document | required | Project to conform. |
| `assets` | `{ "<source-id>": "<path>" or "<https URL>" }` | `{}` | Original file or [remote](#remote-media) URL per source. |
| `proxies` | `{ "<source-id>": [{ "path": "<path>", "madeFrom"?: <fingerprint>, "colorPipeline"?: "<string>" }] }` | `{}` | Proxies per source in preference order. |
| `frames` | `{ "<source-id>": ["<path>" or null, ...] }` | `{}` | Image sequence frame files in order (`null` for gaps). |
| `purpose` | `preview`, `preview_proxy`, `thumbnail`, `remote_edit`, `export_original`, `export_proxy` | `export_original` | Intended media use. |
| `remoteContentHash` | `skip`, `verify` | `skip` | Whether to read and hash remote originals that record `content_sha256` ([Remote media](#remote-media)). |

- Returns `{ "catalog": ..., "report": ... }` (`AssetCatalog` and `ConformReport` in `alpha2/assets`). `report.ready` is `false` if any issue blocks.
- An original that is read must have what its source's `kind` stands for: a picture whose size can be read for `video` and `image`, sound alpha2 reads for `audio`. Otherwise the blocking issue `missing_stream` names the `stream` (`video` or `audio`) and, for a sound track of another codec, the `codec`.
- An original that ends before the media it declares, as a download or a recording that stopped does, has the issue `cut_short`, which never blocks. Its `duration_ticks` is that of the media it holds: a clip up to there exports, and one that goes past it fails with `MEDIA_DAMAGED`.
- A file need not begin at 0: `fingerprint.start_ticks`, when present, is [where its first picture or sound is](media-facts.md#start). A clip of the whole file reads from there to `duration_ticks`.
- An `offline` original and its `offline` issue include `path` when provided. `CONFORM_FAILED` messages format as `<source>: offline (<path> not found)` and note sibling files matching under different Unicode normalization when present.
- What a host measured of a local file, and its SHA-256, are reused by later requests of the same host while the file's identity, length, modification time and change time are unchanged and its last change was at least 3 seconds before it was read. What a failed or stopped read left is not reused. A write that leaves all four unchanged (through a memory map on some network file systems) is not seen. `--max-requests 1` reads every file fresh.
- Local paths are passed to FFmpeg as absolute `file:` URLs, so filenames like `take:1.mov` are never parsed as protocols.

## Remote media

Values in `assets` (`conform`, `export`, `still`, `extract`, `processPlugin`), `resources` (`export`, `still`, `extract`, `processPlugin`) or `input` (`proxy`) starting with `https://` (case-insensitive) are read via HTTP byte ranges when allowed by `--media-origins` (default `none`, refusing all URLs with `MEDIA_REFUSED`). `http://` values and URLs in any other path field (`proxies`, `frames`, `effectAssets`, `fonts`, outputs, `outputPath`, `renderCache.directory`) fail with `INVALID_REQUEST`.

- **URL format**: absolute, <= 8192 bytes, ASCII host, optional port `1`-`65535`, no user info. Fragments are dropped; query strings (such as signed URL signatures) are sent. Two sources sharing a URL read one object.
- **Initial probe**: sends `GET` with `Range: bytes=0-262143` and `Accept-Encoding: identity` (never `HEAD`). Requires `206` with a numeric `Content-Range` total, no content encoding, a single part, and a strong `ETag` or `Last-Modified` (otherwise `MEDIA_RANGE_UNSUPPORTED`; `200` is refused without reading the body). `404`/`410` yields `offline`; `416` with `bytes */0` yields empty/`unsupported`. Each URL is probed once per request, whatever it answers and however many sources name it, and up to eight URLs at once; when several fail, the error names the first source in the project's order.
- **Consistency**: subsequent ranges send `If-Match` (`ETag`) or `If-Unmodified-Since` (`Last-Modified`) and require a matching total and the probe's `ETag`, strong or weak, or its `Last-Modified` when it named no `ETag`. A range without it is asked again, and after 5 attempts in a row fails with `MEDIA_CHANGED`. A range shorter than asked (the probe's included) is read and the rest asked again; a later range that starts elsewhere or ends past the asked byte, a changed total or validator, and `412`/`404`/`410`/`416`/`200` fail with `MEDIA_CHANGED`.
- **Network policy and TLS**: follows up to 5 redirects (each `https:` on a listed origin; `301`/`308` cached for the request; violations return `MEDIA_REFUSED` with `details.policy: "redirect"`). Private addresses are refused under `--media-private-addresses refuse` (`details.policy: "address"`); see [Security: SSRF and private-address rules](security.md#ssrf-and-private-address-rules). Certificates use the platform verifier (`MEDIA_TLS_FAILED`).
- **Timeouts and retries**: 10 s connect, 15 s response head, 15 s of reading a body without 16 KiB. Connection errors, resets, truncated bodies, timeouts, and `408`/`429`/`500`/`502`/`503`/`504` are retried from the next unread byte: at once when the attempt brought at least 16 KiB, else after a backoff of 250 ms, 500 ms, 1 s, 2 s. A longer `Retry-After` replaces the backoff if it is within the remaining wait (otherwise `MEDIA_BUSY` with `details.retryAfterMs` <= 60000); a shorter one does not, and a date counts from the answer's own `Date`. After a failed attempt the next request asks for 256 KiB, and each answered request doubles that. A range fails with `MEDIA_UNREACHABLE` after 5 attempts in a row that each bring less than 16 KiB, a read after 30 s in which less than 16 KiB arrived. Network waits never trigger `DECODE_STALLED`; `cancel` aborts waiting reads within 10 ms (`CANCELLED`).
- **Per-request cache**: stores 256 KiB LRU blocks up to `memory.remoteCacheBytes` (default 64 MiB, min 4 MiB, scaled on small machines), never shared across requests. Sequential reads prefetch 1 MiB growing to 8 MiB; a prefetch that fails fails no read, and a failed request for a block with its prefetch is asked again for the block alone. The readers of one source share the ranges in flight. Provider sources (SVG, Lottie, PDF, etc.) and remote resources are read whole bypassing this cache.
- **Fingerprinting and `remoteContentHash`**: remote originals compare `byte_length`, stream facts, duration and color ([Media facts](media-facts.md) says how they are measured). `modified_ms` (from `Last-Modified`) is recorded and never compared, so an object replaced by one of the same length and facts is noticed only with a recorded `content_sha256` and `"verify"`. The same goes for two files of one length written within one second on a server that names only `Last-Modified`. `remoteContentHash: "verify"` reads and hashes the full object when `content_sha256` is recorded, once per request however many sources name it; `skip` compares as `consistent` rather than `identical` (provider sources are always hashed when recorded). `@alpha2-sh/node` (`remoteContentHash`) and Python (`remote_content_hash`) expose `"skip"`/`"verify"` on `conform`, `export`, `export_audio`, `still`/`stills`, and `extract`, omitting when unset and rejecting invalid values with `INVALID_INPUT` before starting a host.
- **Render cache and telemetry**: render cache keys remote sources by their whole URL, the probe's `ETag` and `Last-Modified`, and length. The parameters of a complete AWS Signature Version 4, Google V4, S3 or Google V2, CloudFront or Azure SAS signature are left out of the URL, so a new signature of the same object hits; any other query names another object and misses. Export `performance` reports `remoteBytes`, `remoteRequests`, `remoteRetries`, and `remoteReadWaitMs`.
- **Redaction and errors**: logs, conform `path`, `failure.diagnostics`, and errors show only scheme, host, port, and path. `MEDIA_*` errors include `details.source`, `details.url` (redacted), and `details.status` if received. Expired signed URLs fail with `MEDIA_REJECTED`.

## `export`

Renders a project range and encodes it to MP4, MOV, Matroska, or WebM, or writes audio only to one of those or WAVE.

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `project` | project document | required | Project to render. |
| `assets` | `{ "<source-id>": "<path>" or "<https URL>" }` | required | Source file paths or [remote](#remote-media) URLs. |
| `startTicks`, `endTicks` | integers | required | Timeline range in ticks (120,000/s) from 0, widened to the frame grid. |
| `frameRate` | `{ "num", "den" }` | required | Output frame rate. |
| `output` | path | required | Destination file. Extension (`.mp4`, `.m4v`, `.mov`, `.mkv`, `.webm`, `.wav`, or `.m4a` for audio-only `mp4`; case-insensitive) must match `container` if both are set. Refused if it exists unless `overwrite: true`. |
| `overwrite` | boolean | `false` | Atomically replaces an existing regular file at `output` on completion (non-regular files fail with `IO_ERROR`). On Windows, waits up to 10 s if another process holds `output` open without delete sharing. |
| `container` | `mp4`, `mov`, `mkv`, `webm`, `wav` | from `output` extension | Output container (`wav` is audio-only). |
| `proxies`, `frames` | as for `conform` | `{}` | Proxy definitions and image sequence frame lists. |
| `media` | `original`, `proxies` | `original` | `proxies` uses fresh proxies where available, originals elsewhere. |
| `resources` | `{ "<source-id>": { "<locator>": "<path>" or "<https URL>" } }` | `{}` | External resources referenced by SVG `<image href>` or Lottie image assets. |
| `remoteContentHash` | `skip`, `verify` | `skip` | As for `conform`. |
| `effectAssets` | `{ "<resource-id>": "<path>" }` | `{}` | Effect resource files (such as `.cube` LUTs). |
| `fonts` | `["<path>", ...]` | `[]` | Font files in fallback order for captions, text, and SVG text. |
| `effects` | effect definitions | `[]` | Runtime WGSL `effect`, `transition`, or `generator` definitions (`EffectDefinition` in `alpha2/effects`; see [Runtime effects](runtime-effects.md)). |
| `includeAudio` | boolean | `true` | Include audio track. |
| `includeVideo` | boolean | `true` | `false` writes audio only (requires `includeAudio`), opening no GPU or video encoder. Refuses `videoCodec`, `videoEncoder`, `alpha: true`, and `bitDepth` (`INVALID_INPUT`); ignores `videoQuality`, `inputPolicy`, `strategy`, `renderCache`, `effects`, `effectAssets`, and `fonts`. |
| `videoCodec` | `h264`, `hevc`, `vp9`, `av1`, `mpeg4-part2`, `prores` | container default | Must be supported by the container. `prores` is 422 HQ, or 4444 with `alpha: true`. |
| `alpha` | boolean | `false` | Preserve transparency (omits project background). Supported only for 8-bit `vp9` in `webm`/`mkv` or `prores` 4444; others fail with `INVALID_INPUT`. |
| `bitDepth` | `8`, `10` | `10` for `prores`, else `8` | 10-bit output for `hevc`, `av1`, `vp9` (profile 2), and `prores`. Refused (`INVALID_INPUT`) if the renderer lacks `features["output.tenBit"]`. |
| `videoEncoder` | FFmpeg encoder name | host-selected | Specific encoder listed in `capabilities.encode.video` or GPU-resident path. |
| `videoQuality` | level or `{ "bitrate", "mode"?, "quantizer"? }` | `high` | Levels: `very-low`, `low`, `medium`, `high`, `very-high`. `bitrate` is bps; `mode` is `constant` or `variable`. |
| `audioCodec` | `aac`, `opus`, `pcm-f32`, `pcm-s24`, `pcm-s16` | container default | PCM codecs are `wav`-only: `pcm-f32` writes 32-bit float; `pcm-s24`/`pcm-s16` scale by `2^23`/`2^15`, round half-to-even, and clip without dither. |
| `audioQuality` | level or `{ "bitrate" }` | `high` | Ignored for PCM codecs. |
| `stems` | array (<= 32) of stem objects | `[]` | `{ "node": { "track": "<id>" } \| { "bus": "<id>" }, "tap"?: "post_fader" \| "pre_fader", "output": "<path>", "audioCodec"?, "audioQuality"? }`. Captured pre-master (no master effects, gain, loudness, or limiter). Requires `includeAudio`. |
| `loudness` | `{ "targetLufs", "truePeakCeilingDbtp"? }` | none | Integrated loudness target (`-60` to `0` LUFS) and true-peak ceiling (`-20` to `0` dBTP, default `-1`). A mix shorter than 400 ms is measured over its whole length. Requires `includeAudio`. Matches `compose` `compile` output. |
| `inputPolicy` | `auto`, `gpu-required`, `cpu-readback` | `auto` | Frame handoff to encoder: `auto` prefers GPU-resident, `gpu-required` fails with `GPU_OUTPUT_UNAVAILABLE` if unavailable, `cpu-readback` forces readback. |
| `strategy` | `render`, `prefer-copy`, `require-copy` | `render` | `prefer-copy` remuxes untouched source packets when eligible, and renders HEVC with an alpha or extra layer and a range that holds pictures an edit list hides; the sound is copied too when the copy plays what the render plays, and otherwise encoded beside the copied pictures, with the reason in `audioCopyIneligible`; `require-copy` fails with `COPY_INELIGIBLE` if ineligible. A source that cannot be read fails the export with its own code (`MEDIA_*`) and `failure.phase` `decode` under both. |
| `renderCache` | `{ "directory", "quotaBytes"?, "backlog"? }` | none | Caches rendered frames across exports with matching project, files, effects, host build, and GPU. A file is the same while its path, file number, length, modification time and change time are, so one replaced or copied back to its path counts as new. `quotaBytes` defaults to 4 GiB; `backlog` is `skip` (default) or `wait`. |
| `memory` | `{ "inFlightBytes"?, "decodeQueueBytes"?, "reverseCacheBytes"?, "audioWindowBytes"?, "providerSourceBytes"?, "decoderSessionBytes"?, "remoteCacheBytes"?, "scale"? }` | host defaults | Export byte budgets (see [Memory budgets and admission](#memory-budgets-and-admission)). |

### Containers, codecs, and color

Each container supports only codecs decoded by mainstream players (first listed is default):

| Container | Video codecs | Audio codecs |
| --- | --- | --- |
| `mp4` | `h264`, `hevc`, `vp9`, `av1`, `mpeg4-part2` | `aac`, `opus` |
| `mov` | `h264`, `hevc`, `mpeg4-part2`, `prores` | `aac` |
| `mkv` | `h264`, `hevc`, `vp9`, `av1`, `mpeg4-part2` | `aac`, `opus` |
| `webm` | `vp9`, `av1` | `opus` |
| `wav` | none | `pcm-f32`, `pcm-s24`, `pcm-s16` |

- Unknown containers, mismatched extensions, unsupported container/codec combinations, video in `wav`, codecs unavailable in the host's FFmpeg, or more sound than the 4 GiB a `wav` holds (3.1 hours of stereo `pcm-f32`) fail with `INVALID_INPUT` before opening outputs.
- A `wav` of 16-bit mono or stereo has the plain header of 44 bytes. Any other `wav` has a `WAVE_FORMAT_EXTENSIBLE` header with the channel mask of its layout: 68 bytes, or 80 with the `fact` chunk of `pcm-f32`. An odd number of sample bytes is followed by a zero byte that the `data` size does not count.
- `capabilities.encode.containers` reports the same table (`id`, `extensions`, `audioOnlyExtensions`, `video`, `audio`, `defaultVideoCodec`, `defaultAudioCodec`), alongside `encode.video`, `encode.audio`, and `encode.output` (`{ "alpha", "tenBit" }`).
- `mp4` and `mov` files have their index (`moov`) before the media data, so a player can start one from a plain link before it has the whole file. The host moves it there while `finalizing`, which writes the media data a second time in place.
- Matroska and WebM store millisecond timestamps, so frames align to the frame grid within 0.5 ms. The file states the frame rate the rounded times come from. On reading, alpha2 puts the pictures of such a file, whichever program wrote it, back on the frame grid of a constant rate.
- Every export is SDR tagged BT.709 (primaries, transfer, matrix, limited range) in container and bitstream where supported (not MPEG-4 Part 2). Pixels are stored sRGB-encoded. Sources tagged BT.709 or sRGB produce identical codes; other matrices/ranges are converted, BT.2020 and Display P3 primaries convert to BT.709, and PQ/HLG sources are tone-mapped.

### Export result

Typed as `NativeExportResult` (or `NativeAudioExportResult` when `includeVideo: false`) in `@alpha2-sh/node`:

| Field | Description |
| --- | --- |
| `output` | Absolute path of the written output file. |
| `publish` | `{ "method": "rename-no-replace" \| "placeholder-rename" \| "rename-replace", "stagedLocally": <bool>, "retries": <count> }`. |
| `frames` | Encoded video frames (`0` for audio-only exports). |
| `audioFrames` | Samples per channel written (`0` without audio; `null` when audio packets were copied). |
| `effectiveRange` | Actual timeline range widened to the `frameRate` grid (audio-only exports match the video grid and write silence if nothing sounds). |
| `videoPipeline` | `readback`, `gpu-resident`, or `packet-copy` (`null` for audio-only). |
| `videoRateControl` | `{ "bitrate", "mode", "modeRefused", "quantizer", "quantizerRefused", "applied", "level", "source" }`: the rate asked for and what the encoder ran. `applied` is `quantizer`, `quality` (the quantizer on the encoder's own scale), or `bitrate`. `mode` is the mode asked for; `modeRefused` says why the encoder runs another one and is `null` otherwise. OpenH264 does not hold a `constant` rate, and `h264_mf`/`hevc_mf` run the mode of the Media Foundation transform for a `variable` one. |
| `videoEncoderFallbacks` | Encoders attempted before selection: `[{ "encoder", "hardwareAccelerated", "kind", "reason", "detail" }]`, where `kind` is `absent`, `busy`, `unsuitable`, or `unknown`. |
| `gpuOutputPathFallback` | Present when the GPU encoder refused a frame or the final flush on a working device (Linux, macOS and Windows) and the export started over on readback, which adds the time already spent; names encoder, last frame sent, and reason. |
| `audioEncoder` | Audio encoder used (`null` for PCM). |
| `stems` | Per-stem results in request order: `[{ "node", "tap", "output", "container", "audioCodec", "audioEncoder", "audioRateControl", "publish" }]`. |
| `renderCache` | `null` without a `renderCache` request; `{ "status": "unavailable", "reason" }` when the cache was not used; otherwise `"status": "used"` with the frames taken (`hits`), stored (`writes`) and not stored, by reason. `discarded` counts frames not stored because a file the request names changed while the export ran: frames are stored once every such file still is the one the export began with. |
| `unmatchedFontFamilies` | Sorted font families named by project text that matched no supplied font (matching checks all font name table entries after NFC + lowercase; unmatched text uses fallback order). Also present on `still`. |
| `media` | Media sources read during export. |
| `providerDiagnostics` | What a source drawn by a provider (SVG, Lottie, PDF, LaTeX, image sequence, HDR image and others) could not draw as asked, once per source and distinct note, in the order seen: `[{ "source", "kind", ... }]`. The kinds are listed under [Provider diagnostics](#provider-diagnostics). Also present on `still`. |
| `providerDiagnosticsOmitted` | How many notes past the first 256 `providerDiagnostics` leaves out. Also present on `still`. |
| `decodeDiagnostics` | Per-source damaged-input counts, `decoderSessionsShort`, and `{ "type": "layerDropped", "code": "alpha-dropped" \| "extra-layers-dropped", "source", "reason" }` for sources decoded opaque. |
| `memoryPolicy` | Budget source per field (`request`, `env`, `default`, `machine`, or `gpu`) and `machine: { "effective", "source", "available" }`. |
| `renderMs`, `fps` | Total export duration and overall frame rate. |
| `encoderTeardownFailure` | Teardown stall or panic after the output was published (`null` otherwise; stuck threads drain the host with `threads-abandoned`). |

For audio-only exports (`includeVideo: false`), `videoPipeline`, `videoCodec`, `videoEncoder`, `videoRateControl`, `renderer`, and `adapter` are `null`, and failure reports omit `adapter`.

### Provider diagnostics

| `kind` | Other fields | Meaning |
| --- | --- | --- |
| `missing_font` | `families` | Text names a font that was not given; it is not drawn. |
| `substituted_font` | `families` | Fonts the document names but does not embed; the nearest standard font is drawn. |
| `missing_image` | `href` | A referenced image was not given in `resources` or is too large; it is not drawn. |
| `unreadable_image` | `href`, `reason` | A referenced image cannot be decoded; it is not drawn. |
| `unreadable_item` | `item`, `reason` | A page or item of the file that does not open. |
| `unsupported_feature` | `feature`, `path`, `count` | A feature that is left out, where it is first used, and how many places use it. `path` is a JSON pointer in a Lottie file or an OpenEXR header, a page of a PDF (`page 2`), and an element of an SVG (`/svg/g[2]/rect[1]`, counted among siblings of its name; for a style rule, its `style` element; in an SVG image, a path in that image). |
| `normalized_delay` | `first_frame`, `frames`, `declared_ms` | Frames whose declared delay is too short to keep are shown longer. |
| `non_finite_samples` | `count` | Samples that were NaN or infinite, drawn as `0`. |
| `out_of_half_range` | `count` | Samples outside the half-float range, clamped to it. |
| `reduced_precision` | | 32-bit float channels drawn at half-float precision. |

### Performance counters

The `performance` object splits `renderMs` and reports pipeline timings and resource counters:

| Counter | Description |
| --- | --- |
| `setupMs` | Export start to first frame loop iteration (includes `encoderProbeMs`, `encoderOpenMs`, and `loudnessMs`). |
| `encoderProbeMs`, `encoderOpenMs` | Video encoder selection and open durations (`null` for packet copy). |
| `loudnessMs` | Loudness measurement pass duration (`0` without `loudness`). |
| `firstFrameMs` | Time until frame 0 is handed to the encoder. |
| `finishMs` | Last frame handoff to response (drain, mux, publish). |
| `steadyFps` | Encode rate between 10th and 95th percentile frame completions (`null` for < 3 frames or packet copy). |
| `audioDecodeMs`, `audioMixMs`, `audioWaitMs` | Decoding and mixing the sound, which a video export does on a thread of its own beside the frame loop, and how long the loop waited for it. Only the wait is part of `renderMs`. |
| `encoderSurfaceWaitMs`, `encoderPlaneWaitMs` | GPU-resident waits for an encoder surface or prior handoff plane pair (D3D12/Vulkan). |
| `encoderInputReadyWaitMs`, `readbackWaitMs` | Backend GPU waits: VideoToolbox input readiness and CPU readback waits. |
| `sourceDownloadBytes`, `sourceDownloadMs` | Decoded surfaces that could not be imported into the renderer and were downloaded to CPU. |
| `encoderInputCopyBytes`, `encoderInputCopyOperations` | Copies into encoder input (estimated from frame bytes with `encoderInputCopyEstimated: true` for hardware encoders fed CPU frames). |
| `gpuRenderMsPerFrame`, `gpuPackMsPerFrame` | Mean GPU timestamp-query times (sampled every 8th frame) over `gpuTimeSampledFrames`, or `gpuTimeUnavailable` explaining absence. |
| `gpuSubmissions` | `{ "frames", "splitFrames", "maxPerFrame", "maxPredictedMs", "overBudget" }` (`null` on CPU renderer). Frames predicted heavy are split into submissions under 1/8 of the GPU watchdog; `overBudget` counts unsplit or capped submissions (also warned on stderr). |
| `decodeQueueOversizedSets` | Decoded frame sets exceeding unscaled `decodeQueueBytes` that waited to run alone. |
| `remoteBytes`, `remoteRequests`, `remoteRetries`, `remoteReadWaitMs` | Remote media transfer counters (present when remote media is read). |
| Audio-only `performance` | `{ "setupMs", "loudnessMs", "audioDecodeMs", "audioMixMs", "audioWriteMs", "finishMs", "peakAudioWindowBytes", "realTimeFactor" }` (plus `remote*` if remote media was read). |

### Output publishing and stems

- Before rendering, the host conforms media for `export_original` (or `export_proxy` when `media: "proxies"`); failures return `CONFORM_FAILED` with `details` holding the conform report.
- An output that matches any request input (asset, proxy, frame, resource, effect asset, font, or supplied plugin file, by file identity including hard links), or lies inside an input folder, fails with `INVALID_REQUEST` before work begins, also with `overwrite`. The same holds for an input at a name the output uses for itself: its partial file, both probe files, and for a proxy `<stem>.a2picture.<ext>` with its own three. An input named `alpha2-stage-*` directly in the temp directory is refused too.
- Duplicate outputs of one request, one output at a name another uses for itself, or stems naming unknown tracks/buses fail with `INVALID_INPUT` (`INVALID_REQUEST` for the outputs of `processPlugin`).
- Before rendering, the host probes the output directory with `<stem>.a2probe1.<ext>` and `<stem>.a2probe2.<ext>` (then removes them) to check random-offset writes and non-replacing renames. Directories incapable of non-replacing rename fail with `IO_ERROR`. Sequential-only mounts (such as uncached rclone FUSE) stage into the temp directory and copy into the partial file on completion. The staging file is `alpha2-stage-<pid>-<n>.<ext>`, readable by its owner only on Linux and macOS, and locked while its export runs; the next staged export removes those no running export holds. A finished render that cannot be copied stays there as `alpha2-kept-<pid>-<n>.<ext>`.
- Exports write to `<stem>.a2partial.<ext>` beside `output` (names too long for the folder hash to `<stem prefix>~<8 hex digits>.<tag>.<ext>`). An active partial file fails with `OUTPUT_IN_USE` after a 250 ms wait; stale partial files from killed processes are deleted and recreated.
- Outputs sync every 256 MiB during write, then sync before atomic publish and directory sync. Without `overwrite`, publish uses `renameat2(RENAME_NOREPLACE)` (Linux), `renamex_np(RENAME_EXCL)` (macOS), or `MoveFileExW` without replace (Windows). On filesystems refusing those (exFAT on macOS, some FUSE mounts), the host creates an exclusive empty placeholder and renames over it (`placeholder-rename`). Windows retries moves blocked by open handles for up to 10 seconds.
- Finished renders are never deleted on publish failure: the host moves the file to `<stem>.a2kept.<ext>` (up to `a2kept99`) and fails with `OUTPUT_PUBLISH_FAILED` (`details.keptPath`). If that move also fails, the partial file remains. Once the encoder starts finishing, a failed progress write no longer aborts the export.
- **Stems**: audio-only exports finish all files, then publish stems in order and main output last. Video exports complete stems in their own pass before video rendering, then publish stems in order after main output succeeds. If a later publish fails, the error appends `already in place:` with published paths (also `details.outputsInPlace`, absolute paths) and deletes remaining partial files.

### Memory budgets and admission

- `inFlightBytes` covers GPU-packed readbacks and queued encoder frames. Explicit values (request or `ALPHA2_EXPORT_IN_FLIGHT_BYTES`) below 1 readback + 2 packed frames fail with `RESOURCE_LIMIT` before opening outputs; defaults raise to that minimum.
- On the GPU-resident path, `inFlightBytes` covers the renderer's plane ring and the least encoder surfaces (about 500 MB for 8-bit 4:2:0 at 7680x4320). Defaults raise to that minimum when the readback path has no hardware encoder for the export, `inputPolicy` is `gpu-required`, or the pinned encoder takes GPU frames only, and never above `capabilities.gpu.memory.budgetBytes`. Otherwise a smaller budget falls back to the readback path, or fails with `GPU_OUTPUT_UNAVAILABLE` when nothing else may serve the export.
- A decoded frame set larger than unscaled `decodeQueueBytes` waits for the queue to drain and runs alone (`decodeQueueOversizedSets`).
- `decoderSessionBytes` caps concurrent video decoder sessions (scaling decoder threads down to 1 or rotating sessions; never fails an export itself; see [`native.md`](native.md#decoder-sessions)).
- `providerSourceBytes` covers open extension sources. The animated images and image sequences an export shows at the same time each keep an equal share of it in decoded frames, at most 256 MiB; a share too small for a frame decodes more often, with the same output. For a source a [reader](#readers) holds, what the reader says it holds counts.
- On memory-constrained hosts/containers, default budgets shrink proportionally to half of usable memory, and default `inFlightBytes` is capped at a quarter of `capabilities.gpu.memory.budgetBytes`.
- **Pre-render admission**: before opening outputs, `export` and `still` compare their working set with available memory (lower of OS available memory and remaining cgroup/job limit excluding file cache). The working set is 1 frame in flight, the decoder sessions the render will open, 1 decoded frame set at largest source size and system-memory renderer images. A session decoding on a discrete GPU counts 3 pictures of system memory, any other one its estimated size (see [`native.md`](native.md#decoder-sessions)). Where that is too much, the host first keeps fewer idle sessions, then lowers decoder threads, then the session count (not one set with `ALPHA2_DECODER_SESSIONS`). If one session with one thread still does not fit, the request fails with `RESOURCE_LIMIT` (`failure.stage: "machine-memory"`). `failure.stage: "decoder-surfaces"` means that `hardware-required` needs more decoder surfaces in one frame than `ALPHA2_DECODE_SURFACES` and `ALPHA2_DECODE_SURFACE_BYTES` allow.
- **Linux cgroup watchdog**: every 50 ms during rendering (every 5 ms once past 85% of the limit), if cgroup working set (charge minus `inactive_file` and `active_file`) reaches 95% of the lowest cgroup limit (v1 or v2), the host stops the newest running export first, between two steps of the frame it draws, with `RESOURCE_LIMIT` (`failure.stage: "memory-limit-reached"`). Uncaught kernel OOM kills report `HOST_OOM_KILLED` (`OUT_OF_MEMORY`) in clients.

### Readers

The host reads SVG, PDF, Lottie and LaTeX sources in reader processes (`alpha2-host source-reader`), and has a reader read each font file of a request once before it draws with it. `--reader-isolation`, `--reader-memory-limit` and `--reader-call-timeout` on `serve`, `export` and `conform` set the policy ([Security: Readers](security.md#readers)); Node and Python clients pass them through their `readers` option (`isolation`, `memoryLimitBytes`/`memory_limit_bytes`, `callTimeoutMs`/`call_timeout`), and `capabilities.readers` shows what is in force. No request can change it.

A request whose file ends its reader fails, the message names the source or the font file, and the host stays `ready`:

| `details.reader` | Code | Meaning |
| --- | --- | --- |
| `{ "ended": "crashed", "signal" }` or `{ "ended": "crashed", "exit" }` | `INVALID_INPUT` | The file ended the process that read it, by a signal or with an exit code (neither where the system names none), and does so again. |
| `{ "ended": "memory-limit", "limitBytes" }` | `RESOURCE_LIMIT` | It needed more memory than one reader may use. |
| `{ "ended": "time-limit", "limitMs" }` | `RESOURCE_LIMIT` | One call took longer than it may. |
| `{ "ended": "not-started" }` | `INTERNAL` | The reader did not start. Says nothing about the file. |

`conform` reports the first three as `unsupported` with the reason and goes on with the next source.

## `still`

Renders 1 to 256 project frames to 8-bit sRGB RGBA PNGs (straight alpha, SDR BT.709) in a single decode pass, writing files or returning response attachments.

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `project` | project document | required | Project to render. |
| `assets` | `{ "<source-id>": "<path>" or "<https URL>" }` | required | As for `export`. |
| `stills` | `[{ "time": <ticks>, "output"?: "<path>" }, ...]` | required | 1-256 entries. `time` >= 0 snaps to the project frame grid; rendered in time order regardless of request order. Duplicate output paths (after Unicode NFC + lowercase, or resolved links) fail with `INVALID_INPUT` (`two stills write one file: <a> and <b>`). |
| `size` | `{ "width", "height" }` | project canvas | Target canvas size (`1`-`16384` each; odd dimensions allowed). |
| `overwrite` | boolean | `false` | As for `export`, applied to all outputs. |
| `alpha` | boolean | `false` | Omit project background and render over transparent pixels. |
| `proxies`, `frames`, `media`, `resources`, `effectAssets`, `fonts`, `effects`, `remoteContentHash` | as for `export` | | Shared with `export`. |

- File outputs use the same partial-file, atomic-publish, and `OUTPUT_PUBLISH_FAILED` rules as `export`. Each still is published as it is rendered; a request that fails or is cancelled after publishing some leaves them in place and names them in its error message (`; already in place: <paths>`) and in `details.outputsInPlace` (absolute paths). An output matching any input fails with `INVALID_REQUEST`. Empty lists, > 256 entries, negative times, or out-of-range sizes fail with `INVALID_INPUT` before rendering.
- Result: `{ "stills": [{ "output", "frameTime", "width", "height", "publish" }], "renderer", "renderMs", "timings": { "decodeMs", "renderMs", "writeMs" }, "media", "providerDiagnostics", "providerDiagnosticsOmitted", "decodeDiagnostics", "unmatchedFontFamilies" }` in request order.
- Stills without `output` have `"output": null`, no `publish`, and `"attachment": <index>` pointing to an `image/png` attachment. Total attachment PNG bytes are capped at 4 GiB (`RESOURCE_LIMIT`). Attached PNGs stay in the host's memory until the answer is written, so give a large batch an `output`. Stills emit no progress frames.

## `compose`

Compiles compose specs and binds templates without a GPU or media reads (same API as Python `alpha2.compose` and browser `alpha2/compose`). Select behavior with `action`:

| `action` | Request fields | Result |
| --- | --- | --- |
| `compile` | `spec`, `facts` (`{}`), `fonts` (`[]`), `templates` (`[]`), `theme` | `{project, assets, loudness, warnings}`; `loudness` is `null` or `{targetLufs, truePeakCeilingDbtp}` |
| `bind` | `template`, `data` (`{}`), `theme`, `templates` (`[]`) | `{spec}` (bound template or expanded template nodes) |
| `dataSchema` | `template` | `{schema}` (JSON Schema of template data) |
| `lint` | `template`, `data`, `templates` (`[]`) | `{issues}` (`template.*` diagnostics with `code`, `severity`, `level`, `path`, `message`, `help`, `fixes`) |
| `requirements` | `spec` | `{media, texts}` (files needing `facts` via `conform`) |
| `templates` | none | `{templates}` (built-in `alpha2/` templates) |

`facts` has shape `{"media": {path: {width, height, frame_rate, duration_ticks, start_ticks, has_audio}}, "texts": {path: text}}` (unmuted videos require `has_audio`). `duration_ticks` is absent for a file whose [length](media-facts.md#length) cannot be measured; a `media` or `audio` node of such a file needs `trim_end`, `music_bed` refuses it, and a slideshow gives `seconds` instead of `fit_to`. `start_ticks` is present for a file that [starts late](media-facts.md#start): without `trim_start` it plays from there. Compile/bind failures return `INVALID_INPUT` with `details: {path, problem}` (e.g., `spec.body.children[2].path`, `data.title`).

## `edit`

Applies one structural edit to a project without a GPU or media reads (same as `alpha2.edit.apply`, browser `alpha2/apply-edit`, and mobile `applyEdit`). Request fields: `project` and `edit`:

| `op` | Fields |
| --- | --- |
| `remove_ranges` | `ranges` (`{"data": id}` of an `intervals` data set, or `{"list": [{start, end}], "anchor": {...}}`), `target` (`{"track": id}` or `{"clips": [id]}`), `ripple` (`none`, `track`, `timeline`; default `timeline`), `invert` (`false`), `padding` (ticks, `0`), `min_duration` (ticks, `0`) |
| `split_at` | `times` (`{"data": id}` using interval starts, or `{"list": [ticks], "anchor": {...}}`), `target` |
| `bake` | `targets`, each an owner and a `property` in lint path syntax (see [Bake targets](#bake-targets)) |

### Bake targets

Every place that takes a data binding can be baked, except a picture `correction`, which has no keyframes.

| Target | Properties |
| --- | --- |
| `{clip, property}` | `visual.position` (`visual.position.distance` on a path), `visual.scale`, `visual.rotation_degrees`, `visual.opacity`, `masks[i].feather`, `masks[i].shape.<field>`, `audio.gain`, `audio.pan`, `audio.effects[i].<param>` |
| `{composition, node, property}` | `effect.params.<name>`, `progress`, `transform.<field>`, `layers[i].opacity`, `opacity`, `masks[i].<field>`, a group's `controls.<name>` |
| `{track, property}` | `captions`, `audio.gain`, `audio.pan`, `audio.sends[i].gain`, `audio.effects[i].<param>` |
| `{transition: {track, from, to}, property}` | `effect.params.<name>` |
| `{master: true, property}` | `audio.gain`, `audio.effects[i].<param>` |
| `{bus, property}` | `gain`, `pan`, `sends[i].gain`, `effects[i].<param>` |

A property whose value is `split` also takes `<property>.channels[i]`; without it, every bound channel is baked.

### Edit semantics

- **Preservation**: `split_at` changes nothing that a project shows or sounds, apart from the limitations below. `remove_ranges` changes only what reached into the removed time: a `time_offset` read, an effect's tail, a compressor's state, a reversed picture read between two frames at the cut, and the grouping of words into cues. All other kept moments render identically for clip video/audio, clip keyframes, captions, timeline-anchored data, and track/master automation. Split clips preserve source offsets and time curves (retaining relevant keyframes); timeline keyframes and data cut and shift; captions trim; transitions move with keyed parameters or are dropped if a removed range crosses them, and their clips then change over at the first such range.
- **`split_at` vs `remove_ranges`**: track mattes and `via` read-through bindings follow their cut clip part when unambiguous. `split_at` skips cuts inside transitions/fades, loop parts starting inside a transition, or unsynchronized matte/read-through cuts (listed in `report.skipped`). `remove_ranges` drops a transition a removed range crosses (listed in `report.transitions`) and refuses the other situations instead. Negative `padding` widens ranges (clamped at tick `0`).
- **Joined clips**: two clips of one track are joined where the second starts at the end of the first and reads the same source on from there at the same speed and in the same direction, as the parts of `split_at` do. Nothing in the project records it: moving, slipping or retiming a part, a gap of one tick, or a transition between the two ends it. A `time_offset` node reads on over such a cut. So does sound with the same stream, channel map and pitch settings: time stretching goes on, and the clips' effects run on into the next clip where both are heard, the effects are the same and no fade lies at the cut. They stop at the end of the last clip. Captions built from words group over it as over one clip.
- **Content in the removed time**: `remove_ranges` removes a range of time, so it cuts what lies there on every track it ripples. The ripple edits of `alpha2/edit` (`rippleTrim`, `rippleDelete`, `deleteClips`, `retime`) edit clips and refuse (`sync_conflict`) when a track that closes time still has a clip, transition or cue in it.
- **Ripple automation**: preserves track, bus, and master curve shapes by keying both sides of each cut, subdividing `cubic_bezier`/`value_bezier` (converting flat-ended `cubic_bezier` segments to `value_bezier`), and expanding `steps`/`points` as needed. Repeating `before`/`after` (and affected `linear` extrapolation) is materialized over the old timeline and switched to `hold`. Generated keys stay in property bounds with boundary crossings keyed; exceeding `MAX_KEYFRAMES` fails with `result_too_large`.
- **`bake`**: clamps baked values to property bounds (keying linear boundary crossings). Mask paths following per-vertex `points` channels bake to straight-vertex path keyframes. Linear source-anchored sets read through a clip preserve interpolation toward the next sample across clip ends, loop passes, and reversed frames.
- **Current limitations of `split_at`**: where a cut inside a loop makes a wrap or a turn the boundary of two parts, the 5 ms fade at the wrap is not kept, and `time_offset` reads and the clip's effects start anew there. A part that plays a backward pass of a `ping_pong` loop is a `reverse` clip, which gives no cues from words. A `ping_pong` loop that ends during a backward pass and is cut in that pass holds its picture where the source time of its last part ends, which is less than one frame before the end of the loop. Effects with a parameter bound through their own clip (`via`) start anew at a cut. Source ranges are whole ticks, so a part may read its source up to 3 ticks (25 microseconds) away from the clip it was cut from, and a backward picture by up to two more ticks at the clip's speed where a project frame is not a whole number of ticks (90 or 144 fps).

### Result and refusals

Returns `{projectJson, report}` where `projectJson` is canonical project JSON and `report` contains `removed` (old-timeline ranges), `moved` (`{from, to}`), `created` (`{id, from}`), for `split_at`, `skipped` (`{clip, time, reason}` with `in_transition`, `in_fade`, `matte_source`, or `read_through`), when an operation removed caption cues, `cues` (`{track, removed}`, ascending indexes into the track's old cue list), and when it dropped transitions, `transitions` (`{track, from, to}`, the old clip ids). A result that breaks a rule of the document other than a limit is a defect and fails with `INTERNAL` (`invalid_result`). Refusals fail with `INVALID_INPUT` and `details.refusal`:

| `details.refusal` | Meaning |
| --- | --- |
| `invalid_project`, `invalid_request` | Malformed project or edit payload |
| `unknown_data`, `wrong_kind` | Referenced data set missing or wrong kind |
| `unknown_target`, `empty_target` | Target track/clips missing or empty |
| `missing_anchor`, `invalid_range` | Missing anchor or invalid range bounds |
| `nothing_to_bake`, `correction_not_bakeable` | Target has no live binding or non-bakeable correction |
| `unbounded_parameter` | Baking a host effect parameter whose bounds only the renderer knows |
| `no_single_reader` | Baking a composition value read via its clip node when clip count != 1 |
| `matte_source`, `read_through` | Cut that no single part of a matte source or `via` clip can follow |
| `in_transition` | Loop part boundary the removal makes inside a clip transition (a removed range that crosses a transition drops it) |
| `in_fade` | Removed range edge, or loop part boundary the removal makes, inside a clip fade |
| `too_many_clips` | The result holds more clips than a track (4,096) or a project (100,000) holds |
| `too_many_cues` | Caption bake exceeds limits (> 65,536 cues or 200,000 mapped words) |
| `result_too_large` | Output exceeds the 64 MiB project limit, ripple automation or a baked property exceeds `MAX_KEYFRAMES`, or the result passes another limit of the document, which the message names (values of a data set, audio effects or delay held at once) |

## `diagnose`

Reports all problems in a document without a GPU or media reads (same as browser `diagnoseProject`/`diagnoseSpec`/`diagnoseTemplate` and Python `alpha2.diagnose_project`/`alpha2.compose.diagnose`).

| Field | Description |
| --- | --- |
| `document` | `project`, `spec`, `template`, or `plugin_manifest` |
| `text` | Raw document text (tolerates non-JSON such as truncated input, trailing commas, or Markdown fences) |
| `options` | `{fix, text, excerpt, limit}` for all kinds; `spec` also takes `facts`, `templates`, `theme`; `template` also takes `data`, `templates` |
| `fonts` | Font file paths for measuring `spec` text during compilation (`[]`; refused with `INVALID_REQUEST` for non-spec documents) |

- Returns [`schema/diagnostics.v1.schema.json`](../schema/diagnostics.v1.schema.json): `{document, valid, diagnostics, omitted}`, plus `text` (when `options.text`) and `fixed`/`applied` (when `options.fix`).
- Each diagnostic includes a `code` from [`schema/diagnostic-codes.v1.json`](../schema/diagnostic-codes.v1.json), `severity`, `path`, and text `span`.
- A document containing problems still returns `ok: true`; unparseable `options` or unreadable font files fail with `INVALID_INPUT`.

## `extract`

Runs an extractor over a source or the timeline and returns validated data sets. Supports client-side extractors (step-by-step over the pipe) or host-run [plugins](plugin-abi.md) (frames never cross the pipe).

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `project` | project document | required | Project document. |
| `assets` | `{ "<source-id>": "<path>" or "<https URL>" }` | required | As for `export`. Source inputs read only their own source even if unused on the timeline. |
| `request` | extract request | required | `{ "extractor", "version", "params"?, "input", "outputs" }`. `input`: `from` (`source` + `source_id`, or `timeline`), `range` (ticks), `passes` (`[{ "start", "direction" }]`), video `size`/`frame_rate` (timeline defaults to project rate; source defaults to every decoded frame, or a grid delivering each frame once at its PTS), audio `sample_rate`/`channels` (`mono` or `source`), source `stream` (absent: the [default track](media-facts.md#default-track)), timeline `node`/`tap`. `outputs` maps output names to data set IDs. |
| `descriptor` | extractor descriptor | | For client-side extractors (mutually exclusive with `plugin`): `id`, `version`, `input` (`from`, `media`: `video` with `format` `rgba8`/`luma8` and `max_size` default 960, or `audio` with `format` `f32`, optional `sample_rate`/`channels`, `block_frames` 64-65536 default 1024), `params_schema`, and `outputs` (`name`, `kind`, `channels`, `interpolation`, plus UI-only `suggest`, `label`, `description`). |
| `plugin` | `{ "manifest", "sha256", "allow_native"?, "force_wasm"?, "supplied"? }` | | For host-run plugins (mutually exclusive with `descriptor`; see [Plugins](#plugins)). `supplied` maps slot names to absolute paths (`{}` default; relative paths fail with `INVALID_REQUEST`). |
| `proxies`, `frames`, `media`, `resources`, `effectAssets`, `fonts`, `effects`, `remoteContentHash` | as for `export` | | `made_from` always records the original's fingerprint even when reading proxies. |

### Timeline audio and validation

- Timeline frames are the project's [stills](#still) at the delivered size. One run draws them all with one set of decoders, which stay open until the run ends; `process` does the same.
- Timeline audio reads the project mixer's stereo master output (after master effects, gain, and limiter, without export `loudness`), resampled to the extractor's rate (`mono` averages L+R; `source` delivers both channels). `input.node` (`{ "track": id }` or `{ "bus": id }`) and `input.tap` (`post_fader` default, or `pre_fader`) tap a track or bus pre-master regardless of solo state (muted nodes produce silence). Past the last clip, audio continues until effects/limiter ring out.
- Invalid requests (unknown output, empty range or start < 0, pass start outside range, unsupported source, source range past `fingerprint.duration_ticks`, unknown `node`, `tap` without `node`, or `node`/`tap` on video or source inputs) fail with `INVALID_REQUEST` before decoding; `params` that break the descriptor's `params_schema` fail with `INVALID_INPUT` before a plugin's artifact or resources are fetched; ranges are never clamped. Sources without a fingerprinted duration yield silence/no frames past EOF.

### Client step protocol

The host sends one `extract.step` at a time and waits for `extract.ack`:

```json
{"protocolVersion":2,"type":"extract.step","requestId":"7","seq":3,"step":"video","time":8000,"width":96,"height":54,"format":"luma8","attachments":[{"type":"application/octet-stream","bytes":5184}]}
{"protocolVersion":2,"operation":"extract.ack","requestId":"7","seq":3,"emits":[{"output":"faces","time":8000,"values":[0.41,0.37,null]}]}
```

| `step` | Fields | Notes |
| --- | --- | --- |
| `begin` | `context`: `params` (the request's, `{}` without any), `range`, `passes`, `from`, `video` (`size`, `format`) or `audio` (`rate`, `channels`, `blockFrames`), `frameRate` (`null` if not timeline/gridded) | Once, first. Load models here. |
| `pass` | `pass`, `direction` (`forward` or `backward`) | Start of each pass. |
| `video` | `time`, `width`, `height`, `format`; 1 attachment | Tightly packed `rgba8` (straight alpha, sRGB) or `luma8`, top row first, longer side <= `size`; a source's frames are read with its declared `color_metadata`, as renders are. `time` is PTS in ticks. |
| `audio` | `start`, `startSample`, `frames`, `rate`, `channels`; 1 attachment | Planar little-endian `f32` samples, channel after channel. |
| `end` | none | Once, last. Whole-range work emits here. |

- `extract.ack` carries `requestId`, `seq`, and exactly one of `emits` and `"error": { "message" }` (gets no response; stale/wrong `seq` is ignored). One with an unknown field, or with both or neither, ends the extraction with `INVALID_REQUEST`.
- Emit shapes (all times integer ticks inside range; in-pass emits cannot exceed delivered time; `end` may emit anywhere in range):
  - Sampled (`points`, `scalars`, `similarity`): `{ "output", "time", "values": [...] }` (finite numbers or `null` for lost channels).
  - `words`: `{ "output", "start", "end", "text", "speaker"? }`.
  - `intervals`: `{ "output", "start", "end", "label"?, "score"? }` (finite score).
  - `values` selects the sampled shape and `text` the word shape. Each shape is closed: a key outside it, or a present field of the wrong type, fails; `null` reads as an absent optional field.
- A source that fails while the run reads it has the code and `details` it has in an `export` (`MEDIA_REJECTED` with `status` and `source`, `MEDIA_DAMAGED`, ...).
- Client-side type violations fail inside the step with `EXTRACTOR_FAILED`; host-side rejections fail with `INVALID_EMIT` (`details: { "index", "reason" }`); ack `error` fails with `EXTRACTOR_FAILED`.
- **Timeouts and bounds**: `pass`/`video`/`audio` acks must arrive within `--extract-step-timeout <ms>` (default `60000`, `0` disables; else `EXTRACTOR_TIMEOUT`). `begin` and `end` have no timeout. Each extraction buffers at most 4 pending `extract.ack` frames, each header <= `MAX_EXTRACT_ACK_BYTES` (64 MiB).
- **Progress**: emits `"phase": "extract"` with `stage` (`begin`, `pass`, `end`), `pass`, `completed`/`total` (`total: null` for source video, also with `frame_rate`; draw `covered` of `span`), and `covered`/`span` in ticks (`covered` monotonic, equals `span` at pass end; `span` is `0` for backward pass starting at range start).
- **Cancel**: `cancel` stops between steps (`CANCELLED`); client exit ends the extraction. It also ends the load of a plugin, while a file is downloaded or hashed and while a wasm module compiles; the compile ends with it unless another run waits for the same module.

### Extract limits and result

| Limit | Constant | Value |
| --- | --- | --- |
| Outputs per descriptor | `alpha2_engine::extract::MAX_EXTRACTOR_OUTPUTS` | 32 |
| Passes per request | `alpha2_engine::extract::MAX_EXTRACTOR_PASSES` | 64 |
| Default video `size` | `alpha2_engine::extract::DEFAULT_MAX_SIZE` | 960 |
| Audio `block_frames` | `alpha2_engine::extract::BLOCK_FRAMES_RANGE` / `DEFAULT_BLOCK_FRAMES` | 64-65536 (default 1024) |
| Data sets per project | `alpha2_model::MAX_DATA_SETS` | 1024 |
| Channels per output | `alpha2_model::MAX_DATA_CHANNELS` | 64 |
| Values per sampled data set | `alpha2_model::MAX_DATA_VALUES` | 4,000,000 |
| Words / intervals per data set | `alpha2_model::MAX_DATA_WORDS`, `MAX_DATA_INTERVALS` | 200,000 each |
| Data set ID / label, text, speaker, channel name | `alpha2_model::MAX_DATA_ID_BYTES`, `MAX_DATA_LABEL_BYTES` | 64 / 256 bytes |
| Points & similarity translation / scalars & scores | `alpha2_model::MAX_DATA_COORDINATE`, `MAX_DATA_SCALAR` | 16 / 1e9 magnitude |
| Similarity rotation / scale | `alpha2_model::MAX_DATA_ROTATION_DEGREES`, `MAX_DATA_SCALE` | 36000 degrees / 1000 |
| `--extract-step-timeout` default | `alpha2-host` `DEFAULT_STEP_TIMEOUT` | 60 s |

Result: `{ "dataSets": [...], "timings": { "totalMs", "clientMs" } }` (sorted by output name; pick a set by its `id`; `clientMs` is `0` for plugins). Each data set anchors to the source (`made_from` = original fingerprint) or timeline, with `made_by` recording extractor, version, params, and for plugins `made_by.plugin` (`version`, `artifact_sha256`, lowercase `manifest_sha256`, and `supplied` recorded by resource name, SHA-256, and length, never path).

### Plugins

When `plugin` is set instead of `descriptor`, the host loads and runs the extractor directly (no `extract.step` frames cross the pipe). Progress starts with `begin` after plugin load and media open.

- **Policy and isolation**: operator startup flags (`--plugins`, `--plugin-origins`, `--plugin-root`, `--plugin-private-addresses`, `--plugin-isolation`, `--plugin-resource-root`, `--plugin-gpu`, `--plugin-warm-workers`) are fail-closed (`PluginPolicy::DEFAULT`) and govern all loads, redirects (max 5 hops), SSRF filtering, private cache permissions, GPU hints, and worker isolation. See [Security: Network and plugin policy flags](security.md#network-and-plugin-policy-flags), [Cache directory permissions](security.md#cache-directory-permissions), [Plugin isolation](security.md#plugin-isolation), [Native commands: serve flags](native.md#serve-flags), and [Plugin ABI](plugin-abi.md). Node and Python clients pass these via their `plugins` option (`mode`, `origins`, `root`, `isolation`, `resourceRoot`/`resource_root`, `gpu`, `warmWorkers`/`warm_workers`, `privateAddresses`/`private_addresses`, and `callTimeoutMs`/`call_timeout` and `memoryLimitBytes`/`memory_limit_bytes` for `--plugin-call-timeout` and `--plugin-memory-limit`), and `--extract-step-timeout` via `extractStepTimeoutMs`/`extract_step_timeout`.
- **Manifest and pinning**: `manifest` is an `https:` URL, `file:` URL, or local regular-file path pinned by `sha256` (`PLUGIN_HASH_MISMATCH` never discloses actual digest or byte length). Artifact/resource URLs must be relative paths under the manifest directory (no `?` or `#`) or `https:` URLs (else `PLUGIN_LOAD_FAILED`). Artifact descriptor must match manifest descriptor.
- **Manifest limits** (`PLUGIN_LOAD_FAILED` if exceeded): `MAX_MANIFEST_BYTES` (1 MiB), `MAX_PLUGIN_ARTIFACTS` (64), `MAX_PLUGIN_RESOURCES` (64, max `MAX_PLUGIN_SLOTS` 16), `MAX_PLUGIN_ARTIFACT_BYTES` (256 MiB), `MAX_PLUGIN_RESOURCE_BYTES` (2 GiB), `MAX_PLUGIN_RESOURCES_TOTAL_BYTES` (4 GiB).
- **Cache**: downloaded files are stored by SHA-256 in `ALPHA2_PLUGIN_CACHE` (else `<host cache>/plugins`; missing home and env fails with `PLUGIN_FETCH_FAILED`), verified on write and before every use, with LRU eviction above `ALPHA2_PLUGIN_CACHE_QUOTA` (4 GiB default, preserving files used within the last hour). Only files the cache made, whose names start with a SHA-256, count and are evicted; others are left alone. Native copies load from `native/` inside the plugin cache and count toward the quota. Compiled wasm modules are kept in `compiled/` there, under the module's SHA-256 and the compiler's settings, and count toward the quota; a file that is damaged or was made by another host version or for another processor is compiled again.
- **Selection and limits**: selects the target's native artifact only when `--plugins native`, `allow_native: true`, and `force_wasm` is false; otherwise selects `wasm`.
  - **wasm**: capped at `--plugin-memory-limit` (`DEFAULT_MEMORY_BYTES`, 1 GiB default, max `2147483648`), 1,048,576 table elements, and `--plugin-call-timeout` (`DEFAULT_CALL_DEADLINE`, 300000 ms wall-clock default); violations return `PLUGIN_LIMIT`. A module that is not in the cache is compiled in a worker process with a memory limit (half the memory of the machine or cgroup, 64 MiB to 2 GiB) and a deadline (five minutes, or `--plugin-call-timeout` when that is longer); `--plugin-isolation in-process` compiles in the host without limits.
  - **Native worker (`process`, default)**: crashes/aborts/protocol errors return `PLUGIN_TRAPPED` (`details.exit`, `details.signal`, or `details.wire`); call timeouts kill the worker and children (`PLUGIN_LIMIT`); worker stderr logs as plugin diagnostics under the log budget.
  - **Native in-process (`in-process`)**: loaded once per host process; crashes terminate the host; calls have no per-call deadline (only the 3x stall limit).
- **Cancellation**: stops downloads between chunks, wasm calls within ~50 ms, and worker native calls immediately by killing the worker. A module compile ends once no run waits for it. With `--plugin-isolation in-process`, module compiles and native calls run to their end.
- **Resource slots**: resolved before fetching artifacts. `file` slots map to `<slot>`; `directory` slots enumerate regular files (following symlinks, skipping `.`-prefixed names) as `<slot>/<relative path>`. Exceeding 1,024 total files, depth 8, 512-byte name, non-UTF-8 name, broken link, or cyclic directory returns `PLUGIN_RESOURCE_INVALID`. Supplied files are read and hashed lazily on first plugin access (counted against call deadline; mid-run modification returns `PLUGIN_FETCH_FAILED`).

## `processPlugin`

Runs a `kind: "processor"` [plugin](plugin-abi.md) over a source or the timeline and streams derived media outputs to files (32-bit IEEE float WAV for `audio` outputs; full-range BT.709 grayscale MP4 for `video_matte` outputs). All plugin policy, isolation, caching, lazy resource resolution, and supplied-slot rules from [`extract` Plugins](#plugins) apply.

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `project` | project document | required | Project document. |
| `assets` | `{ "<source-id>": "<path>" or "<https URL>" }` | required | As for `export`. Source inputs read only their own source even if unused on the timeline. |
| `plugin` | `{ "manifest", "sha256", "allow_native"?, "force_wasm"?, "supplied"? }` | required | Processor plugin to load and run. Passing a `kind: "extractor"` plugin fails with `PLUGIN_LOAD_FAILED`. |
| `input` | request input | required | Same shape as `extract`: `from` (`source` + `source_id`, or `timeline`), `range` (ticks), `passes`, video `size`/`frame_rate`, audio `sample_rate`/`channels`, source `stream` (absent: the default track), and timeline `node`/`tap`. |
| `params` | object | `{}` | Parameters checked against the descriptor's `params_schema`, passed to the processor plugin and used to resolve `lazy` + `when` pinned resources before `begin`. |
| `outputs` | `{ "<output-name>": "<absolute path>" }` | required | Non-empty map from declared media output names in `descriptor.outputs` to unique non-empty absolute destination paths (URLs, duplicate paths, and paths matching any request input or `plugin.supplied` path fail with `INVALID_REQUEST`). Existing files are replaced only when `overwrite` is `true` and only if they are regular files. |
| `overwrite` | boolean | `false` | Replace existing regular output files. Without `overwrite: true`, an existing destination fails with `IO_ERROR`. |
| `proxies`, `frames`, `media`, `resources`, `effectAssets`, `fonts`, `effects`, `remoteContentHash` | as for `export` | | Shared with `export`. `madeBy.input_fingerprint` always records the original source's fingerprint. |

### Progress, encoding, and result

- **Progress**: emits `{"protocolVersion":2,"type":"progress","requestId":"...","phase":"process","stage":"begin"|"pass"|"end","pass":0,"completed":...,"total":...,"covered":...,"span":...}` with the same pass and tick fields as `extract`.
- **Derived media sinks**: `audio` outputs write 32-bit IEEE float WAV starting at the request range start in samples (padding any leading or forward sample gaps with silence). An output with `"channels": "source"` names the speakers of its input. The header is `WAVE_FORMAT_EXTENSIBLE` with a channel mask and a `fact` chunk, so the samples start at byte 80; speakers a mask cannot name have mask 0 (the file claims no positions). A WAV file holds less than 4 GiB: at 48 kHz about 6 hours 12 minutes of mono, 3 hours 6 minutes of stereo and 62 minutes of 5.1. A run whose range is longer than its `audio` output can hold is refused with `RESOURCE_LIMIT` at its first audio block, before the plugin works, even if the plugin would emit less. `video_matte` outputs encode full-range (`AVCOL_RANGE_JPEG`, BT.709) grayscale YUV420 MP4 with a short GOP so `luma8` values `0` and `255` decode to `0.0` and `1.0` alpha without limited-range crushing. The `video_matte` codec is not fixed across platforms and is reported in `codec` (`"vp9"`, `"h264"`, or `"av1"`): the desktop host tries `libvpx-vp9`, then H.264, then AV1. A VP9 matte MP4 written by the desktop host may not decode everywhere (for example as a source on iOS). Every output's partial file is claimed (existing-output rule, `OUTPUT_IN_USE`, missing folder) before the plugin is loaded, as `export` claims its output. All sinks are sealed and hashed into partial files before any destination is published; partial files are aborted and removed on failure or cancellation, and a cancel answers `CANCELLED` even when a partial file cannot be removed (the next claim removes it as stale). The destinations are published together: a cancel that comes after the first move is too late, and the run ends as finished. If a publish rename fails after earlier outputs were moved into place, the error lists the paths already in place (message and `details.outputsInPlace`).
- **Result**: `{ "outputs": { "<name>": <entry> }, "madeBy": { "processor", "version", "params", "input", "input_fingerprint", "plugin": { "version", "manifest_sha256", "artifact_sha256", "supplied"? } }, "timings": { "totalMs" } }`:
  - `audio` output entry: `{ "kind": "audio", "path", "sha256", "bytes", "sampleRate", "channels", "frames" }`.
  - `video_matte` output entry: `{ "kind": "video_matte", "path", "sha256", "bytes", "codec", "width", "height", "frames" }`.
  - `madeBy.input` is the request's `input`, with the fields it gave; `madeBy.input_fingerprint` is the original source's fingerprint, `null` for timeline input. `sourceMadeBy(madeBy, output)` of `alpha2/process` makes a source's `made_by` of it.
  - `madeBy.plugin` uses the project model's `MadeByPlugin` shape (`manifest_sha256`, `artifact_sha256`, optional `supplied` omitted when empty), matching `extract` so callers can store it directly on a source's `made_by`. Hosts storing a derived output in a project document can record its provenance on the source's `made_by` (`SourceMadeBy`: `processor`, `version`, `output`, `params`, `source_id`, `range`, `input_fingerprint`, and `plugin`). The engine validates `made_by` on host-supplied sources and never reads it during rendering.
- **Errors**: `INVALID_REQUEST` (empty `outputs`, empty/relative/URL/duplicate output paths, output matching a request input or `plugin.supplied` path, undeclared or non-media output name, invalid `input` or range), `INVALID_INPUT` (`params` that break the plugin's `params_schema`, before anything is fetched), `MISSING_INPUT`/`CONFORM_FAILED`, a source that fails while it is read as in `export`, `PLUGIN_*` (same load, policy, hash, ABI, artifact, slot, trap, and limit codes as `extract`), `INVALID_EMIT` (refused `audio_block`/`mask_frame` record), `EXTRACTOR_FAILED` (plugin returned status `1`, or emitted no blocks for an `audio` output or no frames for a `video_matte` output), `ENCODE_ERROR`, `IO_ERROR` (including an existing destination without `overwrite: true`), and `CANCELLED`.

## `proxy`

Makes a proxy: a lighter H.264 MP4 copy of one media file's default video track and every audio track, in the size and with the timing an editor needs to preview it in place of the original. It takes no project. Hosts offer it when `capabilities.features.proxyGeneration.available` is `true`.

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `input` | `"<path>"` or `"<https URL>"` | required | The original, a local file or a [remote](#remote-media) URL. |
| `outputPath` | path | required | Destination file, ending in `.mp4`. Refused if it exists unless `overwrite: true`; refused if it is the `input` file. |
| `overwrite` | boolean | `false` | Atomically replaces an existing regular file once the proxy is whole. |
| `longEdge` | integer | `960` | The proxy's longer displayed edge in pixels, from 2 to the largest canvas edge, as far as the encoder takes the size: OpenH264 takes at least 16x16 and at most 9,437,184 pixels. An original is never enlarged. |
| `keyframeIntervalSeconds` | number | `1` | The longest time between two key frames, unless two pictures are further apart. Above 0 and at most 60. |
| `videoCodec` | `h264` | `h264` | Video codec. |
| `audio` | `copy_or_aac`, `aac`, `discard` | `copy_or_aac` | `copy_or_aac` copies the original's AAC packets where the MP4 plays them at the same times, and encodes otherwise. `aac` always encodes. `discard` writes no sound. |
| `hdr` | `reject` | `reject` | A PQ or HLG original is refused with `INVALID_INPUT`. |
| `alpha` | `reject` | `reject` | An original with transparency is refused with `INVALID_INPUT`, since an H.264 proxy is opaque and would hide the layers below. One whose alpha the host drops (`alpha_dropped` in the conform report) is opaque already and gets a proxy. |

- **Picture**: square pixels, upright (the original's rotation, mirroring and sample aspect ratio are applied), each edge rounded to an even number. Every picture keeps the original's time, so the proxy passes `conform` for its original.
- **Sound**: every audio track of the original, in its order, with its sample rate and channels, so a clip's `audio.stream` names the same track in both. Of several tracks the proxy also keeps the title, the language and which are the default. A sample rate that AAC does not have is written as `pcm-s16`. When the host cannot decode one of the tracks, the proxy has the default one alone, and `conform` does not accept it for a clip that names a track.
- **Progress**: `frames` while pictures are encoded, then `finalizing`.
- **Errors**: `INVALID_INPUT` (an input without video, an HDR input, one with transparency, a value out of range, a proxy smaller than any H.264 encoder of the host takes), `CONFORM_FAILED` (the input cannot be read), `IO_ERROR`, `OUTPUT_IN_USE`, `MEDIA_*` and the decode and encode codes of `export`. A failed or canceled request leaves no file. Responses carry no `failure` report.

| Result field | Description |
| --- | --- |
| `output` | Absolute path of the proxy. |
| `recipe` | Names how the host made it. Keep it with the file: when `capabilities.features.proxyGeneration.recipe` has another value, a proxy made now would differ, so make the kept one again. |
| `width`, `height` | Size in pixels. |
| `frameRate` | `{ "num", "den" }` as measured in the proxy ([Media facts](media-facts.md)), or `null`. |
| `durationTicks` | Duration in ticks as measured in the proxy, or `null`. |
| `audioStreams` | The proxy's audio tracks in the order of the original's: `[{ "codec", "sampleRate", "channels", "copied" }]`, with `codec` `aac` or `pcm-s16`, and `copied` telling whether the track is the original's packets. Empty without sound. |
| `videoEncoder` | FFmpeg name of the encoder. |
| `videoPipeline` | `gpu-resident` or `readback`, as for `export`. |
| `hardwareDecode` | Whether every picture was decoded in hardware. |
| `hardwareFallbackReason` | Why pictures were decoded in software, or `null` when none was, or when the host decodes in software only. |
| `bytes` | File size. |
| `elapsedMs` | Time the request ran. |

## Canceling

Send a `cancel` request naming the target `requestId` in `target`:

```json
{"protocolVersion":2,"requestId":"1:cancel","operation":"cancel","target":"1"}
```

Answered immediately upon receipt (without waiting for running requests) with `{"protocolVersion":2,"requestId":"1:cancel","ok":true,"result":{"target":"1","state":"running"},"hostState":"ready"}`:

- `running`: stops the active export, still, proxy, extraction, processor run, or `conform`, also while it reads or hashes its media, decodes an animated image or waits for a reader, deletes partial files, and answers `CANCELLED` while keeping the host running. A cancel stops an export until its file is moved into place; after that the export answers as finished. `capabilities` finishes normally.
- `pending`: records the cancel (retaining the latest 1,024 entries); if a matching request arrives or starts later, it is answered `CANCELLED` without running.

Additional control and signal rules:

- Missing `target` returns `INVALID_REQUEST`. `cancel`/`status` headers > 64 KiB wait in the normal queue and fail with `INVALID_REQUEST`. Responses wait behind any frame currently being written.
- If queued request bytes exceed 256 MiB, arriving requests fail immediately with `RESOURCE_LIMIT` so control frames (`extract.ack`, `cancel`, `status`) stay responsive.
- `SIGTERM`, `SIGINT`, `SIGHUP` (Windows console control events) cancel running work and exit with the signal's status. An idle host first sends `draining` with reason `terminating`, waiting at most 1 second for a client that does not read, then exits. Parent process exit cancels running work and exits with status `143`.
- Forced exit bounds: stall limit + 5 seconds (45 s default) after a signal, or 5 seconds after parent exit (leaving partial files behind). Stdin EOF cancels extractions waiting on `extract.ack`. A second signal of the same kind (or `SIGKILL`) exits immediately with no response and leaves partial files.

## Errors

| Code | Meaning |
| --- | --- |
| `UNSUPPORTED_PROTOCOL` | `protocolVersion` is missing or not `2`. |
| `INVALID_REQUEST` | Malformed frame, invalid UTF-8/JSON, frame too large, mismatched attachments, missing/unknown `operation`, missing/mistyped field, empty `requestId`, `cancel` without `target`, or output matching a request input. |
| `INVALID_INPUT` | Rejected value: invalid project, range, rate, setting, or incompatible options. With `details.reader`, a file crashed its [reader](#readers). |
| `CONFORM_FAILED` | Export media not ready; `details` holds the conform report. |
| `MISSING_INPUT` | Required asset, effect resource, font, or frame file was not supplied, cannot be read, or is not a regular file. |
| `INCOMPLETE_COMPOSITION` | Composition graph has an unconnected input or output in the rendered range (refused before frame 0). |
| `EFFECT_ERROR` | Runtime effect definition, parameters, or shader compilation/execution failed. |
| `GPU_INIT_FAILED` | GPU device creation failed, or `ALPHA2_RENDERER=gpu` found no hardware or pinned software adapter (`details.adapterChoice`; class `INVALID_INPUT`, permanent). |
| `HARDWARE_DECODE_UNAVAILABLE` | `hardware-required` decode mode cannot decode in hardware. |
| `GPU_DEVICE_LOST` | GPU device was lost or stopped accepting work. |
| `GPU_DEVICE_HUNG` | GPU device lost due to export work: a recent submission was seen running for >= half the GPU watchdog (`2000` ms, `ALPHA2_GPU_WATCHDOG_MS`), the OS reported a timeout reset, or a loss recurred on the same frame (batched completions count only if > 2x predicted time; otherwise stays `GPU_DEVICE_LOST`). `failure.diagnostics.gpuSubmission` reports `gpuMs`, `measured`, `submissions`, `watchdogMs`, `frameIndex`, `effects`, and `predictedMs` of the submission the message names; it is absent when only the OS or a recurring loss tells of the hang. |
| `GPU_TIMEOUT` | GPU work timed out, or request stalled in render/readback. |
| `DECODE_STALLED` | Decoder stopped making progress, or request stalled reading media. |
| `ENCODE_STALLED` | Encoder/muxer stopped making progress, or request stalled in an output step. |
| `COPY_INELIGIBLE` | `strategy: "require-copy"` and the range cannot be packet-copied. |
| `GPU_OUTPUT_UNAVAILABLE` | `inputPolicy: "gpu-required"` and the GPU-resident encode path is unavailable. |
| `ENCODE_ERROR` | Encoding or muxing failed. |
| `ENCODER_BUSY` | No video encoder opened because hardware encoder sessions are busy; retryable once other exports finish. |
| `IO_ERROR` | File read/write error, or an output exists without `overwrite: true`. |
| `OUTPUT_IN_USE` | Another running export is writing the same `output`. |
| `OUTPUT_PUBLISH_FAILED` | Render completed but move into place failed; `details.keptPath` is the kept file's absolute path. |
| `CANCELLED` | Request canceled via `cancel` or a termination signal. |
| `RESOURCE_LIMIT` | Budget or limit refused the work (`failure.stage`: `machine-memory` or `memory-limit-reached` for machine/cgroup memory, `decoder-surfaces` for hardware decode surfaces), a font or effect resource is too large ([Bounded limits](security.md#bounded-limits)), the system let the host start no thread for the request, or the GPU device allows no buffer large enough to read one frame back (the message names both sizes; a smaller canvas fits). The host keeps serving, so the request may be sent again. With `details.reader`, a file passed a limit of its [reader](#readers), and will again. |
| `INVALID_EMIT` | Extractor or processor emitted a value or media record refused by the session (`details`: `{ "index", "reason" }`). |
| `EXTRACTOR_FAILED` | Extractor or processor returned `error`/status `1`, emitted no blocks for a requested `audio` output or no frames for a `video_matte` output, or failed client-side emit checks. |
| `EXTRACTOR_TIMEOUT` | Client did not acknowledge a step within `--extract-step-timeout`. |
| `PLUGIN_FETCH_FAILED` | Plugin manifest, artifact, or resource could not be read or downloaded. |
| `PLUGIN_HASH_MISMATCH` | Plugin file SHA-256 or byte length did not match the pin. |
| `PLUGIN_ABI_UNSUPPORTED` | Plugin ABI version is not supported by this host. |
| `PLUGIN_NO_ARTIFACT` | Manifest offers no artifact runnable on this host (message lists offered targets). |
| `PLUGIN_NATIVE_REFUSED` | Only a native artifact applies, and native plugins are not allowed by host or request. |
| `PLUGIN_REFUSED` | Host plugin policy refused the plugin or file (`details.policy: "resource_root"` for `--plugin-resource-root`). |
| `PLUGIN_DESCRIPTOR_MISMATCH` | Artifact `describe` output differs from manifest `descriptor`. |
| `PLUGIN_UNSUPPORTED_FEATURE` | wasm module uses a feature outside the accepted set ([plugin ABI](plugin-abi.md#trust)) or unknown imports. |
| `PLUGIN_LOAD_FAILED` | Invalid manifest (including disallowed `url`) or unloadable artifact (including truncated/null native table). |
| `PLUGIN_TRAPPED` | wasm trap, caught native panic, worker exit without reply (`details.exit`/`details.signal`), or worker protocol violation (`details.wire`). |
| `PLUGIN_LIMIT` | wasm memory/table cap exceeded, compiling a wasm module took more than its memory or time, plugin call deadline exceeded, or in-process native call hit 3x stall limit. |
| `PLUGIN_RESOURCE_INVALID` | Supplied slot file invalid (`details`: `{ "slot", "reason" }`: `missing`, `unknown_slot`, `shape`, `too_large`, `too_many_files`, `too_deep`, `name_too_long`, `not_utf8`). |
| `MEDIA_REFUSED` | Remote media URL/redirect outside `--media-origins`, or blocked by `--media-private-addresses refuse` (`details.policy`: `origins`, `redirect`, `address`). |
| `MEDIA_TLS_FAILED` | Platform certificate verifier or TLS handshake rejected the media server. |
| `MEDIA_UNREACHABLE` | Media server failed across 5 attempts in a row that each brought less than 16 KiB, or 30 seconds in which less than 16 KiB arrived. `details.status` is the last answer's, when the server answered. |
| `MEDIA_BUSY` | Media server returned `429`/`503` with `Retry-After` exceeding remaining wait (`details.retryAfterMs` <= 60000). |
| `MEDIA_RANGE_UNSUPPORTED` | Media server did not honor single-part `206` byte ranges with numeric total and strong `ETag`/`Last-Modified`. |
| `MEDIA_REJECTED` | Media server returned `401`, `403` (e.g., expired signed URL), or another `4xx`. |
| `MEDIA_CHANGED` | Remote source changed mid-request (`412`/`404`/`410`/`416`/`200` or changed length/validator). |
| `MEDIA_DAMAGED` | A source is damaged and the decode policy does not skip the damage: any damage under `strict`, or more than `tolerant` recovers from. Another attempt fails the same way. |
| `HOST_RETIRING` | Host is `draining` and did not start the request, or stopped it before it published any output; resend to another host. |
| `HOST_STALLED` | Host retired because a request thread stalled past three stall limits (`threads-abandoned`), and stopped this request. |
| `INTERNAL` | Host or engine defect; a request panic drains the host with `defect`. |
| `ALPHA2_ERROR` | Uncategorized failure. |

- Core engine codes (`INVALID_INPUT`, `MISSING_INPUT`, `INCOMPLETE_COMPOSITION`, `EFFECT_ERROR`, `ENCODE_ERROR`, `MEDIA_DAMAGED`, `GPU_DEVICE_LOST`, `GPU_DEVICE_HUNG`, `GPU_TIMEOUT`, `RESOURCE_LIMIT`, `INTERNAL`, `ALPHA2_ERROR`) are shared with the browser engine.
- Failed `export` responses also carry `error.failure` (`ExportFailure` in `alpha2/export-failure`, consumed by `alpha2/export-retry`): failure class `code` (`OUT_OF_MEMORY`, `DEVICE_LOST`, `INVALID_INPUT`, `CANCELLED`, `RESOURCE_BUSY`, `DEFECT`, etc.), `phase`, `stage`, `frameIndex`, `hostCode`, and `diagnostics` for the first failure. `RESOURCE_BUSY` (`ENCODER_BUSY`, `MEDIA_BUSY`) includes `retryAfterMs`; `DEFECT` (`INTERNAL`) retries once immediately on a fresh host.

## Security

Every path field opens files with the host process's rights, runtime effects compile untrusted WGSL on the GPU driver, and error/diagnostic payloads contain host paths and device details meant for operators only. Keep the fail-closed defaults (or set `--plugins off`) and restrict `--plugin-origins`, `--plugin-root`, `--plugin-resource-root`, and `--media-origins` when serving untrusted senders. See [Security](security.md) for the full threat model, [path and network containment](security.md#path-and-network-containment), [plugin isolation](security.md#plugin-isolation), and [operator-only diagnostics](security.md#operator-only-diagnostics).
