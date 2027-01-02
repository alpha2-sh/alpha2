# Changelog

All notable changes to this project are documented in this file.

## [0.17.0] - 2027-01-02

### Breaking

- Projects, compose specs and plugin manifests are read only in the forms of their schemas. An
  object written as a list of its fields, a tag written as a number and a word written as an object
  with one key loaded before, although `validateProject` refused them. In a compose spec, a `null`
  that the schema of a field does not take is refused too, also in the items of `comparison_grid`
  and other built-in nodes.
- Subtitle files: `parseCaptions` (npm, Swift and Android) returns `cues` in place of `rows`. A file
  is one caption track, and cues that overlap are stacked. A file that shows more than 256 cues at
  once is refused.
- `@alpha2-sh/editor`: `captionRows` is `captionCues`, `captionsAsset(id, name, cues)` takes the
  cues, and `captionTrackCommands` returns one `trackId` in place of `trackIds`. A document with a
  caption asset that holds `rows` is refused; import the subtitle file again.
- `processPlugin`: `madeBy.input` is the request's `input` on `alpha2-host` and phones, as in the
  browser. The fingerprint of the original is `madeBy.input_fingerprint` on every host, `null` for
  timeline input. `sourceMadeBy(madeBy, output)` no longer takes a third argument.
- `generateProxy` of `@alpha2-sh/node` and the host operation `proxy`: the result has
  `audioStreams`, a list of `{ codec, sampleRate, channels, copied }`, in place of
  `audioSampleRate`, `audioCodec` and `audioCopied`. A proxy now has every sound track of its
  original.
- Proxies have a `recipe` that names how they were made. `ProxyStoreLike` of
  `@alpha2-sh/editor/browser` requires it, and `ProxyRecord` has one. A proxy of another recipe, and
  so each one made before 0.17.0, is `outdated`: it is read only while its original is missing, and
  `generateProxy` makes it again.
- A video with transparency gets no proxy, since a proxy is opaque and hid the layers below. The
  host refuses with `INVALID_INPUT`, the browser with `unsupported_media`, and `conform` does not
  accept an opaque proxy of such a video. A video whose alpha the host drops still gets one.
- `alpha2-host` takes the proxy server for media and plugin fetches from `HTTPS_PROXY`, else
  `ALL_PROXY`, except for the hosts in `NO_PROXY` (also in lowercase). It no longer reads
  `HTTP_PROXY`. An address it cannot use, such as `socks5:`, fails every fetch. The installers of
  the npm and Python packages read the variables they read before.
- A source with one channel plays on both sides, also when its file names that channel left or
  right. Set `channel_map` or `pan` to place it on one side.
- A reversed clip and a backward loop pass count frames from the clip's end. Where an edge lies
  between two frames, they can show a neighboring frame. Editing one edge no longer moves the rest
  of the pictures. Clips of whole frames show what they did.
- WAV files have a `WAVE_FORMAT_EXTENSIBLE` header with a channel mask when they have more than 16
  bits or more than two channels: 68 bytes, or 80 for float samples, whose header has a `fact`
  chunk. This includes the audio outputs of processor plugins, whose samples start at byte 80.
  16-bit mono and stereo keep the header of 44 bytes. A reader must look for the `data` chunk.
- Compose templates: a parameter or a directive (`$if`, `$switch`, `$each`, `$param`) with an
  unknown field or a field of the wrong type is refused, also in a branch that is not taken. So is a
  minimum above its maximum.
- Compose refuses an `audio` node or a `music_bed` of a file without sound, and a matte or an effect
  input that draws nothing.
- Compose plays a file that starts late, such as a transport stream, from its first picture or
  sound. Write `trim_start: 0` for the old result, a still picture in silence first.
- A project can have `start_ticks` in the fingerprint of a source (see Added). Version 0.16.0
  refuses such a project.
- A file whose container crops its picture (the `clap` box of MP4 and MOV, `PixelCrop` of Matroska)
  has the cropped size and shows that part on every host. Import it again where a project recorded
  the old size.
- Native hosts draw a still with unequal pixel densities in its stored shape, as phones and browsers
  do. Import such a still again if its source was recorded with 0.13.0.
- `conform` is not ready for a source whose file has no picture or no sound that alpha2 reads. The
  new issue `missing_stream` names the `stream` and the `codec`.
- `rippleTrim` at a clip's end and `retime` with `ripple` refuse with `sync_conflict` when a sync
  track has a clip, transition or cue in the time that closes, as the other ripple edits do.
- `@alpha2-sh/editor`: an export, `nativeAssets` and a timeline extraction are refused with
  `missing_asset` while a shown text needs an imported font that is not linked. They drew another
  font before.
- `@alpha2-sh/editor`: after `EditorSession.open`, media without a content hash is offline until it
  is linked again: image sequences, files imported with `contentHash: false`, and SVG and Lottie
  documents that refer to other files. Linking a file that differs from the one the opened project
  records is refused with `relink_conflict`.
- `@alpha2-sh/editor`: a project that uses one ID for a source and an effect resource is refused. A
  binding passed as `assetDecisions` also needs `projectDrawsText` and `WasmTextMeasurer`, and
  `proxyMismatches`; `alpha2/wasm` has them. `ExtractionRead` has a `generation`.
- `alpha2/extensions`: a refused call throws an `ExtensionSourceError` with a `kind` (`unsupported`,
  `malformed`, `budget`, `missing_resource`, `mismatch` or `invalid_call`). It threw a string.
- npm package `alpha2`: `visiblePartForStream` replaces `visibleSizeForStream` and also gives the
  columns hidden at the left; `videoStreamFacts` answers `visible` in place of `visibleSize`.
  `editList` replaces `editSkipsAudioStart`. `audioFrameGrid`, `placeOnAudioFrameGrid` and
  `AudioFrameGrid` are removed.
- `alpha2/mediabunny`: `probeAudioStreams(resource, binding)` takes the loaded `alpha2/wasm` module,
  `probeAudioDecode` takes the file after the name, and `streamSampleAspect` and `streamVisibleSize`
  take the container's crop (`streamCrop`) after the binding.
- npm package `alpha2`: an engine binding that is not the `alpha2/wasm` module needs more functions.
  `VideoHeaderBinding` needs `containerCrop` and `pictureGrid`, `AudioDecoderBinding` and
  `AudioLayoutBinding` the readers of sound packets, and `AssetBinding` needs `proxyMismatches`.
- npm package `alpha2`, types: `EvaluatedLayer` has `covered`, and `ComposeTemplateParam` has no
  index signature. `ProxyState` and `ProxyProblem` have `outdated`, `ProxyMismatch` has `alpha` and
  `audio_streams`, and `ConformIssue` has `cut_short` and `missing_stream`.
- `@alpha2-sh/node`: unknown keys in `plugins`, `remoteMedia` and `readers` are refused.
- An export range that starts before 0 is refused.
- Python: `load_templates` of `alpha2.mcp` answers the `templates` and the files it `skipped`. A
  method of an extractor that returns a value or is `async` fails the extraction; its data was lost
  before.
- Python: a `None` in template data, or in a spec written as a mapping, is passed on as `null`. A
  misspelled parameter is therefore refused.
- Host protocol: an `extract.ack` with an unknown field, or without exactly one of `emits` and
  `error`, ends the extraction with `INVALID_REQUEST`. The progress of a source read at a frame rate
  has `total: null`; `covered` and `span` measure it.
- The output of `alpha2 render` and `alpha2 thumbnail` must end in `.png`. `diagnose --output` needs
  `--overwrite` to replace a file other than its input.
- HEVC video that loses pictures, and WebM and MKV files that lose pictures or sound to bytes that
  cannot be read, are reported as damaged. The default policy `strict` fails on them; they stood
  still or skipped before.
- Rust, media: `StreamInfo::alpha` of `alpha2-media` is a `StreamAlpha` (`Unknown`, `Opaque`,
  `Carried`), `SourceAlpha::Vp9SideData` is `BlockAddition`, and `StreamInfo` has `container_crop`.
  The still decoders moved there from `alpha2-host-media`, behind the feature `stills`.
  `SourceFailure::url` and `RemoteError::url` are a `SourceUrl`.
- Rust, containers: in `alpha2-container`, `VideoTrack` has a `ContainerCrop` in place of
  `clean_aperture`, `StreamFacts::visible` is a rectangle, `ContainerReader::description` takes
  `&mut self`, `MatroskaReader` has a lifetime, `HevcPictures` and `HevcPicture` replace
  `hevc_picture_class` and `HevcPictureClass`, and `float_wave_header` is removed. `WavShape` has
  `samples` and `channel_mask`. The function `audio_frame_grid` of `alpha2-time` is removed;
  `AudioPlaces` of `alpha2-container` places sound.
- Rust, native: `keyframe_interval` of the encoder configurations in `alpha2-native` is `key_frames`
  (`KeyFrames`), the `create` functions of the sinks take their configuration by reference, and
  `ProxyMuxReport` has `audio` in place of `audio_codec` and `audio_copied`. In
  `alpha2-ffmpeg-bridge`, `D3D12DecodeMinimum`, `D3D12DecodeMinimums`, `D3D12RefusedSize` and
  `d3d12_refused_size` are `DecodeMinimum`, `DecodeMinimums`, `RefusedSize` and `refused_size`.
- Rust, engine: `ErrorCode` has `ResourceLimit`. A `FrameProvider` that shows overlapping cues needs
  `caption_shift`. `FrameNeed` has `covers`, `ActiveClip` has `shown` and `covered`,
  `EvaluatedLayer` has `covered`, `ActiveAudioClip` has `joined`, and `ActiveCaption` names its
  `cue`, its `row` and the cues it stands `over`.
- Rust, projects and assets: `caption_rows` of `alpha2-model` is removed,
  `CaptionImportError::TooManyRows` is `TooManyAtOnce`, and `ProjectLoadError` has `Form`. In
  `alpha2-assets`, `select` and `proxy_problem` take the sound tracks that clips name,
  `conform_sources` takes the streams that are read, and `AssetEntry` and `ProxyVariant` have new
  fields. `applied` of the report in `alpha2-diagnose` is an `Option`.
- Rust, text: `fonts_from_files` and `font_file_bytes` of `alpha2-layout` take a step that may end
  the read. `TextRasterRequest` of `alpha2-text` has new fields. `RenderError` has
  `ReadbackExceedsBufferLimit`.

### Security

- `alpha2-host` compiles a wasm plugin in a worker process with a memory and a time limit
  (`PLUGIN_LIMIT`), so a crafted module no longer ends the host. `--plugin-isolation in-process`
  compiles in the host, without limits.
- A font, `.cube` LUT or provider source that is a device or a pipe, or is larger than 256 MiB,
  fails its request. It could take the host down. The fonts of one request have at most 1 GiB
  together. `TextMeasurer` of the Python package raises `ValueError` past these limits.
- A plugin manifest, artifact or resource that is a pipe or a device is refused. It hung the
  request.
- Refusing private addresses covers 6to4, Teredo and every other IPv6 range that is not ordinary
  global unicast. Behind a proxy server, the host refuses URLs that name such an address, also with
  a zone, or `localhost`.
- SVG and PDF files with dense dashes, many noise filters or extreme numbers are refused at once.
  They could take minutes, or stop the browser module.
- An export, still, proxy or plugin run no longer deletes an input that has the name of one of the
  output's temporary files. It is refused before any work, on hosts and phones. The `alpha2` program
  never replaces or deletes its input.
- The plugin cache removes only files it made.
- The npm installer refuses an archive in which a link leads out of it through another link.
- The browser plugin loader no longer fetches an `http:` address, or one above the manifest, that is
  written with spaces, control characters or `%2e`.

### Added

- The cues of a caption track may overlap in time. The first stands in its place and each later one
  above it, or below it when the anchor is in the upper half. A track has up to 65,536 cues (was
  4,096) and shows at most 256 at once (`MAX_CUES_AT_ONCE`).
- `start_ticks` in a source's fingerprint and in the `facts` of compose says where the first picture
  or sound of a file is. It is absent for files that begin at 0.
- A file that was cut short, such as a download that stopped, plays and exports up to its last whole
  picture and sound. `conform` reports it with `cut_short`, which does not block.
- Compose: the outline and mask shape `circle`, sized by the diagonal of its area.
- Compose warns of a node whose area is empty (`lint.empty_area`), a fragment that outlasts the
  video (`lint.lasts_past_end`) and children for which a sequence has no time.
- VP8 video with alpha keeps it on native hosts, as in the browser. `capabilities.decode.alpha`
  lists `vp8`.
- The npm packages can be loaded with `require()` in Node.js versions that can require ES modules.
- Host: the degradation kind `gpu` for a lost GPU, `capabilities.remoteMedia.proxy` (`none`, `used`
  or `unusable`), and `renderCache.discarded` in export results, the frames not stored because an
  input changed.
- `@alpha2-sh/editor`: `bridge.conform()` lists `offline_fonts` and `unmatched_font_families`, and
  the report of a browser export has `unmatchedFontFamilies`, as on native hosts. `RuntimeAsset` has
  `start` and `alpha`, and `WorkerPreview.seek` an option `redraw`.
- `alpha2/assets`: `proxyMismatches` tells why the engine would not read a proxy in place of its
  original.
- `alpha2/audio-timeline`: `AudioPump` plays a range once or in a loop without a gap (`setRange`,
  `range`), with `loopedSample` and `AudioPlaybackClock.runSample`.
- `alpha2/gpu-recovery`: `onCanvasesEmptied` and `restored2dCanvas`, to draw again after the browser
  empties its canvases.
- `alpha2/mediabunny`: `INPUT_FORMATS`, `streamCrop`, and `readSoundEdits` and `readPictureEdits`
  for files with edit lists. `AudioTrackSink` takes the wasm module and the edits. `alpha2/media`:
  `pictureGrid` and `EncodedVideoSource.pictureGrid`.
- `evaluateLayers` and `layersAt`: `covered: true` for a clip under an opaque fill. Such a clip has
  `draws: true` again, as before 0.14.0.
- Python: `before` and `after` in `compose.Keys`, and the types `ProcessInput` and `ProcessPass`.
- Rust: `alpha2_gpu::required_limits`, `Renderer::check_rgba8_readback`,
  `alpha2_eval::edit::clip_window`, `ExtensionError::kind`, `alpha2_assets::proxy_mismatches`,
  `picture_edits` and `packet_sound` in `alpha2-container`, `DemuxInput::retime` and
  `retime_fragments` in `alpha2-ffmpeg-bridge`, and `PictureGrid` and `PictureClock` in
  `alpha2-time`.

### Changed

- A cut that removes nothing no longer changes what is shown or heard. `time_offset` nodes, clip
  effects, time stretching and captions made from words go on over a cut whose clips continue each
  other.
- Captions made from words no longer lose a word in a crossfade or when two words start together.
  Both lines are shown, stacked.
- Text: digits, spaces and punctuation are drawn in the first font that has them, also after an
  emoji or between letters of a fallback font. Lines can break elsewhere in such texts.
- Text without a `font_family` is drawn in the first font also when that font is condensed. Text
  animated by character has no optional ligatures, so every letter is one step.
- A caption with a highlight box, and a text with a keyframed stroke width, no longer moves while
  the box or the stroke comes and goes.
- Outlined text that draws at 1080p also draws at 4K. A text that is refused says which limit it
  passed.
- Layout: a flex item with an `aspect_ratio` keeps it when it grows, shrinks or has a `flex_basis`.
  The automatic height of a column and width of a row count `max_height`, `max_width` and the
  content of children with `flex_basis: 0`, and a long text in a row wraps.
- Compose: any transition joins any two nodes, also scenes of several layers and held, looped or
  blank parts, and its `easing` holds for crossfades. Crossfaded scenes share tracks. A group may
  hold a sequence with transitions.
- Glitch, static, block and tile effects draw the same cells on every GPU and on the CPU. Some cells
  end one pixel from where they did.
- The pictures of an AVI file with B-frames come one or two frames earlier, in step with its sound.
- The frame rate of a file is measured in one way on every host. Rounded times, a missing picture
  and B-frames no longer change it, so a short 30 fps WebM is 30 fps. The rate of some files differs
  from the one recorded before.
- A file is as long as its pictures on their frame grid, and sound that ends less than a millisecond
  after them does not make it longer. An MKV or WebM export imported again no longer asks for one
  frame too many.
- Recordings with uneven sound packet times: the sound moves by up to about a millisecond, and a
  slow drift is followed every 2 seconds instead of in jumps.
- Opus is always encoded at 48 kHz.
- A browser refuses files joined without encoding whose sound coding changes, and Ogg files made of
  several streams, with the reason. A file of joined parts states the channels of its widest part.
- The browser plays every edit of an MP4 or MOV file, not only the first. A browser proxy of a file
  with several video edits is refused.
- A browser `generateProxy` refuses a proxy that the engine would not read, and lists why in
  `details.mismatches`.
- On Linux too, a video too small for the GPU counts as `unsupportedSize` in
  `performance.hardwareFallbackReasons`.
- Remote media: up to eight sources of a request are probed at once, and `verify` reads a file once
  however many sources name it.
- SVG: colors in the newer syntax, `rebeccapurple`, variables of the root, CSS transforms with
  units, geometry set in CSS and a plain `background` of the root are read. What the reader does not
  draw is reported as `unsupported_feature`.
- iOS and Android: `Player.update` reads a media file, LUT or resource again when it changed under
  its path, and no longer shows a file that is gone. LUTs may be UTF-16, as on `alpha2-host`. A
  project made on a phone with AC-3, E-AC-3 or MP3 sound and no content hash can ask for that media
  to be linked again.
- Editor: the export range moves with a ripple that reaches every track, and `undefined` in a
  command's patch removes an optional field everywhere.
- Editor preview: a loop plays without a gap, nothing is heard after the end of the range,
  `setMonitorVolume` is heard at once, and a change of the master's gain or effects no longer
  clicks.
- `diagnose` no longer answers `valid: true` for a spec with errors when no facts were given, and
  with `fix` it always answers `applied`.
- `assets` given with a compiled spec add to the spec's own. `ProjectBuilder.source` of the Python
  package takes a path object.
- Whole numbers in `made_by.params` are written without a fraction, so a project has the same text
  from every client.
- Copies of native plugins count toward the quota of the plugin cache.

### First-party plugins

- Packed Windows plugins no longer need the Visual C++ runtime. `alpha2-plugin-pack` refuses a
  library that still does. All nine plugins have a new patch version for this: `alpha2.beats` 1.0.2,
  `alpha2.denoise` 1.0.3, `alpha2.faces` 1.1.1, `alpha2.matte` 1.1.2, `alpha2.object` 1.0.3,
  `alpha2.scenes` 1.0.3, `alpha2.silence` 1.2.4, `alpha2.track` 2.0.1 and `alpha2.transcribe` 1.4.1.
- `alpha2.scenes` finds a black stretch whole when two passes meet inside it, and up to its end in a
  backward pass.

### Fixed

- A transparent PNG or WebP of the canvas's shape hid the layers under it in native exports and
  stills.
- When a video changes its picture size partway, the layers below show in the free area beside it
  again. It was black.
- Replacing or deleting a source file during an export no longer fails the export as damaged media.
- An AVI file with B-frames exports to its end.
- Pictures of WebM and MKV clips were doubled and dropped when a clip started just after a frame.
- Trimmed, multi-edit and fragmented MP4 and MOV files show their pictures at the times the file
  states, the same on every host.
- Small H.264 videos are no longer reported as damaged on NVIDIA GPUs under Linux, or black or
  broken on AMD GPUs. They decode in software.
- On Windows with an Intel GPU, an HEVC video under 64 pixels wide or high no longer ends the GPU
  device and with it every later render of the process. It decodes in software.
- On Android 10, an HEVC file that also lists the parameter sets of another video, as files joined
  without encoding do, decodes in software. It gave no picture and no error.
- On phones, a decoder that ends without a picture is replaced by the next kind, and a video that no
  decoder gives a picture of is refused as unsupported. It looked like an empty video.
- With `videoDecode: "auto"`, a hardware decoder that fails in the middle of a video leaves the rest
  to software decode. Only a failure before its first picture did; a later one failed the export.
- A browser export whose video encoder fails only when the file is finished is tried again with the
  software encoder, as after any other encoder failure. It was tried with the same encoder until the
  attempts ran out.
- A host that runs one large wasm plugin and exits keeps the compiled module for the next one. It
  often exited before the module was stored, so the next host compiled it again, 2 s for
  `alpha2.faces`, and it left a partial file behind.
- On Windows, an H.264 export too small for every encoder fails with `INVALID_INPUT` and the smallest
  size, as on the other systems. It failed with `ENCODE_ERROR`.
- A joined H.264 or HEVC file whose header lists several parameter sets has the size, shape and
  color range of its pictures.
- A transport stream that starts shortly before its clock wraps keeps its beginning.
- MKV and WebM exports state their frame rate, so an export of one picture has a length.
- macOS and iOS: two HEVC exports of one project are the same file.
- WebP and PNG pictures stand as their Exif orientation says on every host.
- Lottie: hidden shapes are not drawn, skewed layers lean the right way, a layer or group with an
  opacity fades as one picture, and JPEG and WebP images are read. CMYK and turned pictures inside
  an SVG or a Lottie draw as they do as stills.
- 16-bit PCM in an MP4 or MOV file was read up to 10 ms late, and Opus in an MP4 of a project at 24
  kHz or less played 3 to 5 ms late.
- A cut or seek plays the samples that playing through does, for FLAC and Vorbis in Ogg on desktop
  and recordings with uneven packet times. PCM with packets of changing length in Matroska is at
  most 0.5 ms off after a cut, where it was up to 2 ms.
- An Ogg FLAC file written by FFmpeg was measured up to 96 ms too long, and FLAC files with very
  long blocks could not be read from every place.
- Sound of files joined without encoding keeps its pitch, level and channels past the join.
- Ogg files made of several streams one after another play to their end on desktop and phones.
- Sound of MP4 and MOV files with several edits stays with its pictures after the first edit.
- Chrome: an H.264 video whose stream crops columns at the left showed them, squeezed in.
- In the browser, sound after a pause in a recording played early by the length of the pause.
- Playback no longer hangs the page in Firefox before 164 on Linux, which can block for good when it
  is asked for its output latency. The playback clock takes 25 ms there; `latencyOffsetSeconds`
  corrects it.
- In the browser, an extraction from the start of a trimmed video works, and scrubbing shows no
  pictures that the file cuts away.
- The Opus and AAC tracks of a browser export end where the sound does.
- Browser proxies: those made in Firefox have the colors of their originals; in Chrome one whose
  width is not a multiple of 4 is no longer stretched; those of trimmed files and of files with PCM
  or Opus sound are used; they keep pauses in the sound and every sound track; and those of variable
  frame rate have their key frames in time.
- A paused editor preview and a paused `Alpha2Player` draw again when the browser empties their
  canvas, as Chrome does when its GPU process restarts. `Alpha2Player` also shows its picture again
  after a first GPU loss.
- A browser export whose destination stops taking data fails with `ENCODE_STALLED` instead of
  waiting forever.
- A packet copy into MKV starts at 0, without the sound its source hides. `prefer-copy` works for
  sound joined from several parts, and renders a video whose container crops the picture.
- The render cache no longer shows an old file when one is replaced with its length and date kept,
  or another remote file when two URLs differ only in the query. A file replaced during an export
  leaves no frames there.
- `unmatchedFontFamilies` also names the missing fonts of frames taken from the render cache.
- A remote file that is replaced during a request is noticed also with a weak `ETag` or without a
  validator. Reads wait between attempts whatever `Retry-After` says, give up on a server that sends
  almost nothing, and get through connections that are cut often. Redirects to a target with a space
  or a letter outside ASCII are followed.
- A host that serves exports of changing sizes keeps an NVIDIA GPU on Linux. It changed to another
  adapter or the CPU after about 26 smaller exports.
- Pictures up to the documented canvas size work on GPUs whose buffers allow it. Elsewhere the
  request fails with `RESOURCE_LIMIT` and names both sizes.
- A cancelled `processPlugin` run of `alpha2-host` leaves no output behind.
- A browser proxy cancelled just before it is kept is not kept.
- `generateProxy` of `@alpha2-sh/node` no longer holds a long pause in the sound in memory, 1.4 GB
  for an hour, and can be cancelled while it writes one.
- `alpha2 transcode --video-codec prores` works, and `diagnose --fix --output` never leaves a
  half-written document.
- `validateProject` refuses a text style with an empty keyframe list, as the engine does.
- `getCapabilities`, `exportProject`, `still` and `stills` of `@alpha2-sh/node` apply the `readers`
  policy.
- Node and Python: a wrong option is named with `INVALID_INPUT` instead of being passed on, and the
  types declare every field of the results.
- The exceptions of the Python package can be pickled and copied. Its command line refuses a project
  file with a repeated field.
- Ctrl-C in a terminal no longer cancels an export that the program wants to finish, and during
  `alpha2-node install` it removes the partial download.
- Node and Python: a client that is dropped ends its hosts. A call from inside a callback of the
  same client that could never start is refused instead of waiting forever.
- MCP server: a broken file in the template directory no longer breaks every template tool, and
  JSON-RPC batches are answered in sessions of protocol version 2025-03-26.
- Compose: a video lasts as long as its body's `duration`, also when its content ends earlier. A
  cell of a grid that freezes or loops keeps its own `duration`.
- Compose: a staggered child whose turn comes after its parent's end no longer shows from the start.
- Compose: a crossfade out of a stack, grid, box, group or title fades it out instead of dropping it
  at the end.
- Compose: a `scale` entrance or exit on a stack, grid or box scales it as one, `motion_blur` works
  in groups, mattes and masks, an entrance that overshoots compiles in a group, and a counter shows
  its `end` in its last frame.
- Compose: captions fade and move with the node they are in, `clean-light` captions are readable,
  and the bar of `bar-bottom` holds every line.
- Compose: `alpha2/circle-reveal` uncovers wide and tall areas. A picture in a box with only a
  `width` or a `height` keeps its shape.
- Compose: `bindTemplate` expands templates named inside the data, and the data schema of a template
  refuses line breaks and empty file names where binding does.
- A layout box with `padding` or `border` that holds a text or an image is as high as its content
  needs.
- Dashed borders with round ends no longer fail at some sizes, dashes of length 0 draw every dot,
  and a box with `follow: "units"` is not drawn while its text is hidden.
- A `line_clamp` that ends at a blank line keeps that line, and a line that breaks at a soft hyphen
  ends with a hyphen.
- Subtitle import keeps WebVTT cues that begin with a line of spaces, and text that follows a blank
  line inside a cue.
- The transitions `random-squares`, `revolve` and `mosaic-tiles` start and end on the right picture.
  Generators with a large offset look the same on every renderer. `outline` has no holes and draws
  nothing at width 0.
- `insertKey`, `insertPointKey` and `insertTimeKey` keep the line after an upright end, a part cut
  out of a wait keeps the direction of a clip with `orient: "path"`, and `bake` keeps a value still
  while its data is lost.
- The last, partial pass of a looped clip shows a caption word only where it plays the middle of the
  word.
- A project opened in a running editor no longer shows or exports the media of the one before when
  their source IDs agree.
- In the editor, renaming a project, track or bus no longer discards the result of a running
  extraction. A result from a document that is no longer open is refused.
- In the editor, clips whose group an unplaced composition also uses can be deleted, effect commands
  keep a composition's exposed controls and inputs, and removed nodes and clips leave no metadata
  behind.
- In the editor, an import, proxy or extraction whose worker dies no longer waits forever. Aborting
  a hash or a plugin download stops a stalled read.
- In the editor, cancelling an export while its backend cleans up cancels it and releases its
  output.
- In the editor, Play pressed while a preview binding is pending is no longer lost. A drag that
  turns back while a picture is loading leaves no earlier picture on screen.
- In the editor, a store listener subscribed twice is called twice, and none is called after it
  unsubscribed. `rendererReason` says why the preview or an export draws on the CPU after a GPU
  loss.
- iOS and Android: the channels of AC-3, E-AC-3 and MP3 sound are read from the sound, and the color
  of AV1 and VP9 from the stream when the file has no color tag.
- iOS and Android: H.264 and HEVC files that carry their parameter sets in the packets open on iOS
  and have the right size, crop and range. A crop that changes partway is followed.
- iOS and Android: RF64 and BW64 WAV files open. A gap between two edits of an MP4 no longer shows
  pictures from the start of the file.
- iOS and Android: damaged sound fails with `MEDIA_DAMAGED`, FLAC and MP3 go on after it, and the
  Android preview no longer stands still for ten seconds after damaged packets.
- iOS and Android: releasing a `Player` inside its diagnostic listener no longer stops an iOS app,
  and a play with a negative `setAudioOffset` ends after its sound.
- iOS and Android: a cancelled export with stems leaves no output behind. An export whose hardware
  encoder fails says why where there is no software encoder.
- A backward pass of an extraction no longer starts with the frame after its range, and the audio
  output of a processor has as many samples as its source.
- One invalid sample in a float WAV file no longer stops every extraction of it. It is read as
  silence.
- In the browser, a second run of one extractor object records only the files that run read.

### Known issues

- In Firefox and Safari, an H.264 video whose stream crops columns at the left lacks its last
  columns.
- A file with several video edits gets no proxy in the browser. `generateProxy` of `@alpha2-sh/node`
  makes one.

## [0.16.0] - 2027-01-01

### Breaking

- `@alpha2-sh/editor`: `videoConversion` of a bridge applies to its preview only. `startExport`
  converts with the engine unless its own option says otherwise, and timeline frames read for an
  extractor always do.
- npm package `alpha2`: what reads a video stream's headers takes the loaded `alpha2/wasm` module.
  `MediabunnyVideoDecoder.open(id, resource, wasm, options)`,
  `new WebCodecsVideoDecoder(id, source, wasm, options)`, `MediabunnyVideoInput.open(wasm)`;
  `chromaSitingForStream`, `sampleAspectForStream` and `visibleSizeForStream` as the first argument;
  `streamChromaSiting`, `streamSampleAspect` and `streamVisibleSize` after the packets. The engine
  binding of `MediabunnyAdapterFactory`, `ExtractBinding` and `ProcessBinding` must have
  `videoStreamFacts`.
- `alpha2/mediabunny`: `readVideoOrientation` takes a track instead of a track ID,
  `videoSettingsChange` the track's number among its kind, and `mp4MoovAudioSpeakers` an audio track
  number instead of a `track_ID`, as does `alpha2_container::mp4_moov_speakers`.
- Removed `readMatroskaCodecDelay`, `aacEncoderDelay`, `aacEncoderPrimingProbe`, `AacEncoderProbe`,
  `AacProbeOutcome` and the `aacPrimingProbe` field of export reports. mediabunny measures the
  encoder's priming.
- Rust: `alpha2_host_media::parameter_sets` is `alpha2_container::parameter_sets`.

### Added

- `generateProxy` in `@alpha2-sh/node` and the host protocol operation `proxy` make an H.264 MP4
  proxy of one media file on the export path, with the original's picture times and sound.
  `capabilities.features.proxyGeneration` says whether the host can.
- `BrowserBridgeOptions.proxyStore` (`ProxyStoreLike`) and `createProxyStore` in
  `@alpha2-sh/editor/browser`: an application keeps and makes proxies itself. A stored proxy may be a
  `File`, a `RangeFile` or `{ url, name, path? }`.
- `runtimeAssets.proxyWorkerFactory` with the `@alpha2-sh/editor/proxy-worker` entry converts proxies
  in a worker.
- `videoStreamFacts` in `alpha2/wasm`, and `stream_facts` and an AV1 sequence header reader in
  `alpha2_container::parameter_sets`.
- `removedEncoderDelay` and `AudioTrackSink` in `alpha2/mediabunny`.
- Plugins receive an optional `isolated` boolean in the `begin` context (`Context::isolated` in the
  SDK): `true` when a native plugin runs in a worker process, where a crash fails only the run.

### Changed

- The bundled FFmpeg is 8.1.4 (was 8.1.3), with the same formats, encoders and library versions.
- mediabunny is 1.66.8 (was 1.56.2). An application that also uses it should move to the same
  version, or its bundle holds both.
- A seek in an H.264 MP4 or MOV file in the browser leaves out pictures that no other picture needs,
  and a scrub goes on from where the last one stopped. A file without such pictures decodes as many
  as before.
- In the editor, a new seek stops one that has shown no picture for 100 ms (longer after each stop
  that showed nothing), so a drag over widely spaced keyframes keeps showing pictures. Up to five
  frames before a scrub's answer are kept for steps back.
- A browser proxy of an MP4 or MOV file copies its AAC, asks for the hardware H.264 coders where
  there are any, and is encoded to a bitrate.
- A browser reads the chroma siting, pixel aspect and cropping of H.264, HEVC and AV1 with the reader
  a native host uses.
- A WAV export of float samples has a `fact` chunk, and one of 24-bit samples is
  `WAVE_FORMAT_EXTENSIBLE`, as FFmpeg writes them.

### First-party plugins

- `alpha2.transcribe` 1.4.0 runs on a Vulkan GPU on Windows and Linux x86-64, in a plugin worker
  process of engine 0.16.0 or later. It continues on the CPU where there is no Vulkan, no GPU with
  enough free memory, or a GPU that fails to load the model or the first window.

### Fixed

- On Windows with an NVIDIA GPU, a video smaller than the GPU decodes (VP9 and AV1 below 128x128,
  HEVC below 144x144, H.264 below 48x64) is decoded in software. Its export failed with
  `GPU_DEVICE_LOST` before.
- On Linux, a video that changes midway to a size the GPU does not decode goes on in software. Its
  export failed before.
- macOS: an export of an H.264 or HEVC video whose left or top crop begins partway, such as a joined
  or transport stream recording, showed the pictures from there on shifted.
- macOS: an export that cut back into an MPEG-TS video, to a time between two keyframes, stopped with
  "hardware accelerator failed to decode picture".
- The chroma siting and pixel aspect of an HEVC stream whose predicted reference picture sets leave a
  picture out, on native hosts.
- In the browser, Opus in MP4, WebM and Ogg no longer plays early, and HE-AAC with an `iTunSMPB` tag
  starts at its first sample.
- Safari: MP3 and HE-AAC no longer play 12 to 66 ms early.
- Safari: exported H.264 and HEVC files name their real color, BT.709 in limited range. They were
  tagged as sRGB, and in MP4 and MKV as full range, so some players showed them washed out.
- A browser export whose audio encoder never opens ends with `ENCODE_STALLED` instead of waiting.
- In the editor, a pause left an old picture on screen after an edit made while Play was starting,
  and when a second Play stopped the first before its frame was drawn.
- A browser proxy whose encoder stopped before the first picture waited forever. It now fails as
  `proxy_stalled`, and a cancel ends it.
- A browser proxy is made with the software coders when the browser's hardware decoder fails on the
  original, as Chrome's can on Linux. It failed with "Decoding error" before.

### Known issues

- When several editor previews start at once on a Windows laptop, the picture at the playhead can
  come up to 1.7 s after the first pause, because the GPU is still busy. It needs no seek or edit,
  as this entry first said.
- In Firefox a browser proxy shows the preview in slightly wrong colors, greens a little darker for
  example. Exports read the originals unless asked for the proxies.

## [0.15.0] - 2026-12-30

### Breaking

- `@alpha2-sh/editor`: `WorkerPreview.replaceProject` takes the project instead of its JSON
  text.
- Rust, `alpha2-geometry`: `VectorOp::Fill` holds an `Outline`, and `coverage_key` takes one.

### Added

- `alpha2/project-parts`: `ProjectCutter` cuts a project into the parts a receiver lacks, and
  `WebEffectRegistry.syncProject` loads them. `loadProject` still takes the whole text.
- `alpha2/project-handle`: `ProjectHandle` holds a project in the engine and answers questions about
  it: `layersAt`, `lint` and `bakedValues`. `sync` after an edit hands over only what changed.
- `Player.updateParts(request, leftOut, parts)` on iOS and Android updates a preview with only the
  parts of a project an edit changed, as `ProjectCutter` cuts them.
- `hitTestAll` in `alpha2/geometry`, `alpha2/wasm` and the mobile library lists every paint under a
  point.
- The editor's `diagnostics.host` counts project loads: `projectLoads`, `projectFullLoads`,
  `projectBytesSerialized`, `projectBytesSent`, `projectPartsSent`, `projectPartsReused` and
  `lastProjectLoadMs`.
- Rust: `alpha2_model::ProjectParts`, `Project::check_json_size`, `EngineProject::of_valid_after`,
  `ActiveIndex::of_valid_after`, `edit::baked_values_json`, `query::hit_test_all`, and
  `KeptOutlines` and `Outline` in `alpha2-geometry`.

### Changed

- An edit sends the editor's preview, its preview worker and a mobile player that uses `updateParts`
  only the parts of the project it changed. Beside a data set of 886,032 values, loading a step of a
  drag takes about 3 ms instead of about 90 ms.
- An undo step and a mobile `Player` no longer keep the project's text in memory.
- An edit keeps the plan and the built scene of every drawing and layout it did not change, and a
  frame of a drawing with animated parts builds only the outlines that changed.
- Projects with large drawings load faster: parsing the paths of a shapes source or a mask takes
  about a tenth of the time natively and a sixth in a browser.
- Editing a large drawing sends only the shape items and composition nodes that changed, and a
  command no longer copies the unchanged rest of it.
- A frame finds its active transitions without reading the ones before it, and its layers in time
  linear in the sources.
- `FrameSupply` calls `setOpaqueSources` only when an answer changed or a load dropped one; the wasm
  renderer has `opaqueSourceCount` for it.
- The limit for one frame (`RESOURCE_LIMIT`) covers a frame kept with `holdFrame` together with
  another frame that is being filled.

### Fixed

- Safari: a clip read through a media element, such as ProRes, could show or export an earlier frame
  than the one asked for: in the first picture of a trimmed clip, in thumbnails, after two seeks to
  one frame, and in an export whose page was hidden.
- Drawing another time (`renderAt`, `readRgbaAt`, export frames) no longer releases a frame kept
  with `holdFrame`.
- `alpha2-host extract` writes data values and interval scores in their shortest form instead of
  widened to 64 bits (`0.1`, not `0.10000000149011612`).
- `failure.diagnostics.gpuSubmission` of a `GPU_DEVICE_HUNG` is the submission its message names,
  and is absent when only the operating system or a recurring loss tells of the hang.
- An export with `renderer: "gpu"` in a browser with no WebGPU adapter and no WebGL2 support fails
  at once with `INVALID_INPUT` instead of after three tries.
- `@alpha2-sh/editor`: `bridge.dispose()`, unbinding a preview and binding another canvas no longer
  wait for a media server that does not answer.

## [0.14.0] - 2026-12-29

### Breaking

- Source lengths: a source's `duration_ticks` is where its last packet ends, measured from the
  packets on every host. Raw AAC, MP3 without a checked frame count, WebM recordings and cut files
  get other lengths than before, and a length that cannot be measured is absent instead of
  estimated. A project that recorded a wrong length and no hash reports `fingerprint_mismatch`:
  import the file again. A `media` or `audio` node of a file without a length needs `trim_end`. The
  rules are in `docs/media-facts.md`.
- Default track: where a project or request names no stream, every host reads the first track
  flagged default, else the first, among the sound alpha2 decodes. FFmpeg's choice by bit rate and
  the `enabled` flag no longer count. Name `stream` to read another track.
- Damaged media fails with the new code `MEDIA_DAMAGED` (failure class `INVALID_INPUT`, not retried)
  instead of `ALPHA2_ERROR`, and media in a form alpha2 does not support with `INVALID_INPUT`. A
  file cut off before the end its container declares is damaged on the desktop and on phones:
  `strict` fails at the cut, `tolerant` ends there and reports it.
- Projects: ids, and names of effect parameters, effect resources, composition inputs and controls,
  are at most 256 bytes (`MAX_ID_BYTES`, `model.identifier_too_long`). A field of a paint, a path or
  an animated style value that is given twice is refused (`shape.repeated_field`).
  `validateProjectJson` and `validateProject` refuse, as the engine does, a repeated side or axis in
  a layout, and in `made_by.params` text that is not well-formed Unicode and numbers out of range.
- Compose: `media.label` is removed (Python `compose.Media(label=)` too). The items of a comparison
  grid keep theirs.
- Compose: fields that had no effect or cannot fit are refused where they are written: paint,
  transform, clip and container fields in `box` of a placed picture; `blend_mode`, `clip_path`,
  opacity and transforms of a box around a picture, and its keyed `border_radius`; a box or counter
  that reaches past the canvas; a zoom at or below 0; gradient fields of another gradient kind;
  captions `max_chars` without `words`, and `highlight` without `karaoke` or `pop`; `duck_depth_db`
  without `duck_under`; `fit_to` with `seconds`; `stagger` where nothing enters or leaves; font
  sizes over the limits; a gap or inset that leaves no room; an item field in `box` that would
  replace what its node writes itself (`fill` beside `color`, `opacity` on both a box and its item),
  and `opacity`, `translate` or `scale` there when the node's own opacity, times, fades or motions
  use it; and `duck_under: "body"` beside a `duck_under` of one node in a sequence of that body.
- Compose: with its templates expanded, a spec nests at most 127 levels, directives counted, and
  nodes nest at most 64 deep.
- Plugins: `params` that break a plugin's `params_schema` are refused with `INVALID_INPUT` on every
  host before anything is fetched or loaded. In the browser `runExtractor` and `runProcessor` take
  the loaded plugin itself, and refuse a plugin made with other params than the request's.
- Plugins: a wasm module that lacks an export of the ABI, or has an export or host import of another
  type, is refused when it is loaded (`PLUGIN_LOAD_FAILED`). The export name `alpha2_growth_refused`
  is reserved.
- `alpha2-host` starts child processes (`alpha2-host source-reader`) for SVG, PDF, Lottie and LaTeX
  sources and for font files; see Security. Where child processes are forbidden, pass
  `--reader-isolation in-process`, or `readers` with that `isolation` in the clients.
- Host protocol: a host that lost a hardware encoder or a render cache folder no longer drains. It
  sends `state: ready` with reason `degraded` and stays, and the entries of `details.degradations`
  are objects `{ kind, name, on, reason }` instead of strings. The Node and Python clients replace
  such a host once per loss.
- `alpha2-host serve` ends with exit code 1 when its client reads no output for the single-step
  stall limit (120 s by default). A client that reads slowly keeps its host.
- `alpha2-host conform` refuses `--resource`, which it read and never checked. Leave it out.
- `@alpha2-sh/node`, Python: a client copies the environment when it is made and starts every host
  with that copy. After changing `process.env` or `os.environ`, make a new client; Python's
  module-level functions keep the environment of their first call.
- `@alpha2-sh/node`, Python: `installHost`, `install_host` and the OpenH264 installers fail with the
  new code `CACHE_NOT_WRITABLE` when the cache directory cannot be written or its disk is full.
  `plugin.allowNative` and `forceWasm` (`allow_native`, `force_wasm`) must be booleans, and unknown
  keys of `plugin` are refused with `INVALID_INPUT` before a host starts.
- `@alpha2-sh/node`: `GpuOutputCodec.rateControlModes` is `RateControlMode[]` instead of `string[]`.
- `@alpha2-sh/editor`: `transition.add`, `transition.resize` and `transition.remove` move only the
  start of the incoming clip, over its trimmed head; nothing after it moves. The clips must meet,
  and a head that is too short is refused with `outside_source`: trim the incoming clip first
  (stills, adjustments, fills and titles without animation always have enough). `invalid_transition`
  is gone; the codes are those of `alpha2/edit`, with the new `unknown_transition`.
- `@alpha2-sh/editor`: a command whose result breaks a rule of the project model answers
  `invalid_result` everywhere (transactions, `clip.insert` and `paste` answered `invalid_project`).
  `invalid_project` stays for opening and checking documents. `clip.delete` with `ripple` of an
  unknown clip answers `invalid_command`.
- `@alpha2-sh/editor`: a `GraphPreset` has `version` 2 and names its data sets in `requires.data`,
  and `PresetShortfall.data` is required: save older presets again. In `timelineIndex` the `id` of a
  transition or cue is the instance id its commands take, and transitions have `from` and `to`.
  `ownComposition` and `detachComposition` return copies as pairs of original and copy.
- `@alpha2-sh/editor`: `bridge.extractCapabilities()` is `bridge.pluginCapabilities()`;
  `PluginCapabilities.kinds` is required and `pluginProblem` has the reason `kind`.
  `WorkerPreview.replaceProject` takes the project as JSON text.
- `alpha2/edit`: `TimelineChange.removed` is a list of ranges. `rippleTrim` at a clip's end and
  `retime` with `ripple` refuse (`sync_conflict`) other content of the clip's track in the time they
  close, or across the place where they open time.
- `alpha2/mediabunny`: `MediabunnySink` and `MediabunnyAudioSink` need `durationSeconds` (the
  longest the output can be) for `mp4` and `mov`, and `frameRate` with video. They throw a
  `RangeError` without them, and refuse a frame or block past that length with `INVALID_INPUT`.
  `MediabunnyVideoDecoder.open` refuses `maxReadyFrameBytes` with a `RangeError`; it is an option of
  `WebCodecsVideoDecoder` (`WebCodecsVideoDecoderOptions`).
- `alpha2`: `isHdrVideoFrame` is removed; use `resolveFrameColor`. A custom `FrameSupplyEngine` must
  have `holdFrame`. A frame that still misses a source after supply rejects with `MISSING_INPUT`.
- `alpha2`: `new PluginError(code, ...)` takes only codes of `KnownErrorCode`, new in
  `alpha2/export-failure`. `alpha2/effects`: the parameters of `BuiltinEffectCatalogEntry` are
  `BuiltinEffectCatalogParameter`: `min`, `max` and `step` are always there and may be `null`, and
  `enumValues` is there for every type. `alpha2/text` no longer exports `MAX_TEXT_FONT_SIZE`: a font
  size has no limit in pixels.
- `alpha2/wasm`: `PlaybackClock.step` takes `waiting` after `heard`. `supplyYuvFrame` of
  `ExtractSession` and `ProcessSession` takes the stream's `presentationSlackTicks` as its second
  argument and uses the color it is given (`sourceColorMetadata` names the project's declaration).
  `setUploadedFrameBudget` bounds only what is kept beyond the frame being made.
- Swift and Kotlin: `ExportProgressEvent` has `soundDone` and `soundTotal`, in samples per channel
  (a loudness target counts the range twice). An export without video reports 0 `framesTotal` and
  its samples there. `ProcessProgress` and `ProcessProgressEvent` are `RunProgress` and
  `RunProgressEvent`, and `engine.extract` and `engine.extractPlugin` take an optional `RunProgress`
  too.
- Swift and Kotlin: `WaveformLevel.channels` and `ExtractAudioBlock.samples` hold little-endian
  bytes; read them with `channel(index)`. `Waveform` has `startSample`, the time of its first
  bucket.
- Swift and Kotlin: a request whose output is the same file as one of its inputs is refused with
  `InvalidInput`, and one whose project reads a source or effect resource without a path fails with
  `MISSING_INPUT`, both before any work.
- Rust, media: `alpha2-container` has `AudioCodec::Mp2`, `Packet::description`,
  `VideoTrack::largest_packet` and `DemuxError::Truncated`; its `default_track` ignores `enabled`,
  and `TrackInfo.duration` of ADTS and MP3 is absent unless stated and checked. In `alpha2-native`,
  `file_facts` (`FileFacts`) replaces `video_duration` and `visit_packet_times`,
  `ProbeResult.duration` holds no estimate, `DecodeError` has `Damaged`, the `seal` of the audio
  sinks takes a `CancelToken`, `plan_packet_copy` and `PacketCopyPlanner::plan` fail with
  `PlanError`, and `copy_packets` with `CopyError`. `Need::SourceAudio.stream` of `alpha2-engine` is
  optional.
- Rust, audio: `alpha2-audio` no longer has `AudioGraph`, `AudioGraphState`, `GraphStateError`,
  `EqualPowerCrossfade`, `AutomatedGain`, `AutomationCurve`, `AutomationPoint`, `LinearFade`,
  `FadeDirection` and `Gain`, nor `alpha2-host-media` `render_offline`. `history_samples` of
  `Processor` and `ProcessorChain` takes a `SettlingHorizon`, `PlaybackClock::step` a `Heard`, and
  `RealtimeAudioSource::render` two planes.
- Rust, rendering: `RenderError` and `GraphError` are no longer `Copy`. `GpuContext::poll` (use it
  instead of `wgpu::Device::poll`) and the `poll` of a pending readback return a `Result`;
  `ExternalTextureLease::flush_submission` returns a hold to keep until the submission is made;
  `create_vulkan_device_context` takes the owner of the Vulkan device. `ActiveClip::drawn` replaces
  `FrameDesc::draws`; `FrameNeed` has `reduction` and `SourcePresentation` `canvas`;
  `SurfaceImport::prepare`, `prepare_gpu`, `prepare_gpu_planes` and `present_decoded` take a
  `SourceFit`; `WorkingSetOverBudget` has `limit` and `sources`.
- Rust, text and layout: `alpha2_layout::{MAX_FONT_PIXELS, MAX_STROKE_PIXELS, MAX_PADDING_PIXELS}`
  and `alpha2_text::{dilation_taps, MAX_DILATION_TAPS}` are removed. `FontFiles.faces` holds
  `CheckedFont`s, `TextDraw::states` takes the text's `TextLayout` and returns an `Option`,
  `NodeBounds` has `padding`, and `build_scene_in` of `alpha2-geometry` takes the canvas as an
  option. `alpha2_compose::{compile, compile_json, diagnose_json_with_fonts}` and
  `SpecOptions::fonts` take `TextFont` (`font_faces` makes them from files).
- Rust, projects: `edit::apply` returns a `ValidProject`, `TransitionRemoved` is `TransitionRef`,
  and `EditError::TooManyClips.track` is optional. `alpha2_diagnose::shape::check` returns
  `Findings`, which `run::Pack::judge` takes.
- Rust, hosts: `ProviderMedia::new` takes a `SourceOpener` and an `EngineProject`; `ProviderError`
  has `details`, and `ExtensionError` `Reader` and `Cancelled`; `Registry::open_within` takes a
  `FrameShare`; `export_video` takes an `ExportHost` and answers `ExportedVideo`; `EncodeSink::new`
  answers the sink and a `SoundLane`; `SourceFrames` and `StreamSources` answer `SourceError`;
  `AudioStream::open` takes an `Arc<dyn AudioBackends>`; `extract::run` takes a progress callback;
  `MediaSink::audio_block` and `SuppliedAudio` carry the speakers; `SuppliedFrame` has `shown_from`;
  `RequestError` has `InvalidParams`.

### Security

- `alpha2-host` reads SVG, PDF, Lottie and LaTeX sources and font files in reader processes. A file
  that crashes its reader fails its request with `INVALID_INPUT`, one that needs more than 2 GiB (or
  half of the usable memory, when that is less) or more than 30 s for one call with
  `RESOURCE_LIMIT`, each with `details.reader`, and the host serves on. `--reader-isolation
  process|in-process`, `--reader-memory-limit` and `--reader-call-timeout` of `serve`, `export` and
  `conform` set the policy. `conform` reports such a document as `unsupported` and goes on. Readers
  are no sandbox (`docs/security.md`).
- PDF: a page is measured by where its forms, patterns, masks, fonts and appearances are drawn, and
  charged for each use. Cross-reference tables (at most 2,097,152 entries), object streams, those of
  encrypted files too, page trees and the resources of all pages are held to limits before the
  document is loaded; glyph outlines and JBIG2 symbols, patterns and tables count too. Forms,
  patterns and glyph procedures nest at most 64 deep, and the character maps and glyph metrics of
  each font count towards the 256 MiB of a page's streams. A small file can no longer take gigabytes
  or minutes. JBIG2 symbols that are refined or combined from others, or coded with Huffman tables
  of the file's own, are refused.
- SVG: a document is refused when its patterns, inherited lists, style sheets, text spans, gradient
  uses, filter inputs or `tref` copies exceed the reading or memory limits, or when a pattern, clip
  path, mask or filter refers back to itself. References are found in every spelling the converter
  reads, and a long chain of masks no longer overflows the stack.
- Lottie: a frame may copy at most 256 MiB of paths and color stops, mask paths count like fills, a
  trim is refused on a path larger than 1,000,000,000 units and no longer hangs on the frame of a
  morphing path's last keyframe, and an ellipse of extreme size no longer runs out of memory. A
  dotLottie manifest lists at most 1,024 animations.
- Animated images and OpenEXR files are held to 256 MiB on native hosts and in the browser, and a
  source path that is not a regular file is refused instead of blocking.
- Fonts: a CFF or CFF2 font whose glyphs run more than 65,536 charstring steps each or 134,217,728
  together, and a composite glyph past 131,072 points, is refused as invalid, by the mobile
  `setFonts` too. A font whose table directory is unsorted or repeats a tag no longer passes with
  its glyphs unchecked, nor does a small font whose composite glyphs match points instead of giving
  offsets.
- Text: a text that takes more than 536,870,912 drawing steps is refused as too large. This replaces
  the limit on outlines and also counts letters, color glyphs, bitmaps and reveals: a 4K frame
  nearly full of small, detailed emoji can now be refused, while most wide outlines that were
  refused draw.
- Projects that made a host take gigabytes are bounded: many clips of one composition, heavy
  composition steps, shared generated sources, very fine dashes. The caption tracks of a project map
  at most 400,000 words together (`MAX_PROJECT_DERIVED_WORDS`). A composition source that repeats
  the id of a source its composition shows is refused; validation and `diagnose` ran without end.
  Audio effect times near the largest number are refused instead of ending the host or the app.
- Compose, `diagnose`: time and memory grow linearly with the document (nested list parameters,
  groups, masks and mattes in each other, many mistakes, long keys). Templates nested through
  `with`, and masks or mattes nested about a hundred deep, are refused: they ended the browser's
  module, and native processes with a stack overflow. Keys past 64 bytes and defaults copied into
  list items count against the 100,000 values of a binding.
- Media: MP4 files with damaged PCM sample tables are refused, a thumbnail of a file with an extreme
  pixel aspect ratio is refused with a message instead of running out of memory, and a FLAC file
  with an impossible comment length no longer stops the wasm module.
- Hosts: control characters in outside text appear as `\uXXXX` on standard error and in the errors
  of `python -m alpha2`. Messages about downloads and plugin files show no login and no query of an
  address. Staging files in the temporary folder are readable by their owner only on Linux and
  macOS, and those a killed export left are removed.
- Python: `install_host` and `install_openh264` refuse a redirect from `https:` to `http:`, as the
  Node client does.

### Added

- `@alpha2-sh/node`, Python: the `readers` option (`isolation`, `memoryLimitBytes`, `callTimeoutMs`;
  Python `memory_limit_bytes`, `call_timeout`) and `capabilities.readers`; `plugins.origins:
  "manifest"`; `Alpha2AbortError.details`, with `outputsInPlace` when a canceled request had
  finished some of its files.
- Host protocol: progress phase `loudness` while an export with a loudness target measures its mix,
  and `finalizing` for packet copies; drain reason `replaced`, when the host's program file is
  another version; `performance.audioWaitMs`; `hardwareFallbackReasons.surfaceBudget`;
  `videoRateControl.modeRefused`, why an encoder runs in another rate mode than asked (OpenH264 does
  not hold a constant rate); `remoteBytes`, `remoteRequests`, `remoteRetries` and `remoteReadWaitMs`
  on every export path; `providerDiagnostics` and `providerDiagnosticsOmitted` in the result of
  `still`.
- `bake` takes the effect parameters of clips, tracks, buses and the master, sends, transitions,
  group controls and the distance on a path, with the new targets `{ transition }`, `{ master: true
  }` and `{ bus }` (`BakeTarget`). A target whose keys belong to two owners is refused. Edit reports
  name the transitions an edit dropped (`report.transitions`).
- `alpha2/edit`: `addTransition`, `resizeTransition`, `removeTransition`, `deleteClips`,
  `copyCompositionTree`, `withClipIds`, `withTransitionClipIds` and `mapVia`.
- `@alpha2-sh/editor`: commands `clips.delete` (a selection, with `ripple` on all of its tracks at
  once) and `clips.insert`; `ownCompositions`; and `CompiledEditorDocument.end`, the end of what is
  shown and played: pass it as the end of the range when a host exports the compiled project.
- `@alpha2-sh/editor`: `bridge.process` runs processor plugins (matte, denoise) and gives each
  output as a file, and `importFiles({ madeBy })` records what made a file. `alpha2/process` has
  `sourceMadeBy`, `alpha2/project` `validSourceMadeBy`.
- `@alpha2-sh/editor`: `importFiles` and `relink` take `resources`, the files an SVG or Lottie
  document refers to, and `nativeAssets` lists them (`kind: "resources"`; error code
  `invalid_resources`). `RuntimeAsset.report` tells what the engine found in an SVG, Lottie,
  animated image, sequence, OpenEXR or PDF source.
- `@alpha2-sh/editor`: error codes `media_changed` (the file at a reference's URL was replaced:
  import or relink it, do not retry) and `preview_crashed`; export stage `measuring`, and
  `onProgress` of `normalizeExportLoudness`.
- `alpha2`: `Alpha2PlayerOptions.lookAheadTicks` (one second by default),
  `PresentOptions.aheadTicks` and `PresentedFrame.upcomingFrames`: `onRefill` is asked ahead for the
  first frame of a clip about to start.
- `alpha2`, `alpha2/wasm`: `setOpaqueSources`, the `FrameSupply` option `opaqueOf` and
  `MediabunnyVideoDecoder.opaquePicture`, so that what an opaque clip covers is not decoded;
  `reduction` in frame needs, in `FrameSupplyDecodeOptions` and as the last parameter of the upload
  methods; `holdFrame`, `prepareNextEffect` and `uploadPlacedRgba`.
- `alpha2`, `alpha2/wasm`: `needsPlanes`, whether only the engine converts a frame right;
  `supplySourceRgbaFrame` on the extraction and process sessions; `audioNeedsAhead`,
  `audioSeekPreroll`, `audioPacketSeconds` and `mp3PresentedEnd`;
  `EncodedVideoSource.keyframeBefore`, `TrackDecodeFacts.changesSettings`, `UpcomingNeed.continues`,
  `GpuLossReport.lostAt` and `pageGpuLosses.add(lostAt)`.
- `alpha2/mediabunny`: `defaultVideoTrack`, `defaultAudioTrack`, `streamSampleAspect`,
  `videoDecodeRefusal`, and `signal` in `MediabunnyAudioDecoder.open`. `alpha2/hdr-frames`:
  `visibleSizeForStream`.
- `alpha2/project`: `parseFrozenJson` and `frozenCopy`, for values that are validated more than
  once, and `bindableProperties` lists the channels of a split group control. `alpha2/extensions`:
  `ExtensionSource.setFrameShare` and a third argument of `Extensions.open` set how many bytes of
  frames one source keeps.
- `alpha2/layout`: pairs and lists of four sides inside keyframes; `scale` takes one number or a
  pair, and `object_position` a pair. WebVTT import reads the character names of HTML 4 and
  `&apos;`, in text and in speaker names.
- Compose: diagnostics `lint.trim_past_end` and `lint.field_without_effect`; the Python components
  take `inset`, `enter`, `exit` and `duration`.
- Python: the MCP server answers pings while a tool runs, takes `notifications/cancelled`, and sends
  progress of `render_video` to a caller that gave a `progressToken`.
- Python: `cancel=` of `compose.gather_facts`, `compose.compile` and `Video.compile`, and
  `ProjectBuilder(shutter=)`; a mirror address may hold a login. `alpha2-node diagnose` takes
  `--limit`, `--facts` and `--font`.
- `@alpha2-sh/node`: types for `encode.output`, `memoryPolicy` and the FFmpeg fields
  (`HostRuntimeReport`).
- Swift and Kotlin: `Player.setAudioOffset(ms)` (-2000 to 2000) shifts the picture against its
  sound, and `Player.eventReader()` reads the events with `next()` and `end()`.
- Swift and Kotlin: the answers of `export`, `stills` and `frames` (`FramesSummary.reportJson`) have
  `providerDiagnostics`, `providerDiagnosticsOmitted`, `decodeDiagnostics` and
  `unmatchedFontFamilies`; the export report has `decoders`, `videoEncoderFallbacks` and
  `framesOverlapped`; the tracks of a probe have `endTicks`.
- An SVG or Lottie source reports the memory of its converted document in `residentBytes`.
- Rust, files and media: `alpha2_os::{file_stamp, FileStamp, escape_controls, one_line}`,
  `alpha2_media::shown_url`, `host_frames::frame_head` in `alpha2-host-protocol`,
  `ContainerReader::{presented_end, end_needs_every_frame, keyframe_before, description}`,
  `CancelToken::linked` and `ReaderSupplier::take_failure`. New crates: `alpha2-host-worker` and
  `alpha2-host-readers`.
- Rust, engine and rendering: `EngineProject::{set_opaque_sources, of_valid, index}`,
  `OpaqueSource`, `ActiveIndex::of_valid`; `AudioRenderer::{checkpoint, restore,
  set_settling_horizon, audio_needs_ahead}`; `Renderer::prepare_effect`,
  `RenderError::PipelineCreation`, `EffectDef::time_scale`, `EffectCatalog::effect_moves`,
  `LossFlag::lost_at`, `GpuErrorReports::report_loss`, `Display` for `ShaderDiagnostic` and
  `ShaderDiagnostics`; `VisualSource::{shape, draw}` with `FrameShape`; `alpha2_text::{CheckedFont,
  check_font_file}` with `add_checked_font`; and `alpha2_geometry::place_ops`.

### Changed

- Outlines of text are as wide as asked (they were about half a pixel short) with smoother edges, so
  outlined text looks slightly bolder. Outlines, box padding, box offsets and font sizes keep their
  share of the picture at every size: they were cut at 64, 256, 256 and 2,048 pixels, so a 4K export
  differed from its preview. A text past 16,384 pixels a side is refused.
- Among the faces of a font family, one that carries the asked name comes first, then the width
  nearest to normal, then style and weight, so a family with condensed faces draws the normal width.
  The gradients of variable color fonts follow the weight.
- `ramp_up` and `ramp_down` text ranges whose ends meet select everything after or before that
  point; they selected nothing.
- Blurs: a wide blur is drawn on a copy 2, 4 or 8 times smaller, which moves the picture by at most
  0.6 of 255. A blur is nearer to the exact Gaussian and looks the same near the border at every
  output size, so blurs near the picture's border change.
- `glow` and `glint`: `knee` counts up to twice the `threshold`, so a wider one is darker than
  before. `levels` no longer lifts black at a high `gamma`.
- Pictures shown small change slightly: a source shown 1.4 to 2 times smaller is read with four
  samples, so thin lines keep their brightness; one that every clip draws at a quarter of the canvas
  or smaller is stored 2 to 16 times smaller, alike in browsers, on the desktop and on phones; and a
  small Lottie animation is drawn at the size it is stored at.
- Dash patterns finer than half a device pixel, or past 100,000 dashes a stroke, are drawn as an
  even line.
- Sources with alpha keep their bit depth and reach the renderer as planes; BT.709 ProRes 4444 went
  through 8-bit RGBA. RGB sources above 8 bits keep their depth too.
- Sound that is sped up or slowed down with its pitch kept no longer dips at its joins, its pitch
  stays steadier across them, and stereo whose channels cancel keeps its alignment. It also mixes
  several times faster.
- Source samples over 1000 times full scale, which only damaged files hold, are silence.
- A `wav` output that would pass 4 GiB is refused with `INVALID_INPUT` before it is written (`alpha2
  export-audio` too), and a processor run whose WAV would pass it with `RESOURCE_LIMIT` before the
  plugin works.
- Data sets extracted from a video store each `hold` sample from the time its frame is first shown;
  extract old sets again to profit. Splits and trims of clips slower than their source cut at the
  next source tick, so kept frames show what they did.
- Browser and native extraction read pictures and sound alike: browser audio is decoded in fixed
  windows, so blocks do not depend on their size or start, and AAC samples near the former block
  borders change slightly. Mattes keep the times the plugin gave and count from the start of the
  range on every host, and a derived WAV names its speakers with a channel mask: run processors
  again for files made before.
- Extraction and processing work from SDR video in Firefox, from the browser's own conversion
  (`sourceDecode[id].frameFormat` names the format). HDR stays refused there.
- Extraction and processing over the timeline draw all frames with one set of decoders: 6 to 8 ms a
  frame forward and about 14 ms backward over 300 frames at 1080p, where both took 232 to 290 ms. A
  backward pass over a source decodes each stretch about once.
- MP4 and MOV exports, packet copies, mattes and sound-only files have the index in front of the
  media, native and in the browser.
- Clips nobody can see (at zero opacity or scale, or under an opaque clip that fills the canvas) are
  neither decoded nor drawn, and a missing file there no longer fails the frame.
- A frame whose sources exceed 4 GiB on a GPU or 2 GiB on the CPU renderer is refused before any
  decode with `RESOURCE_LIMIT`, stage `working-set-over-budget`, and the number of its sources
  (`failure.sources`).
- An export that would not fit in memory with all its decoder sessions runs with fewer threads and
  sessions instead of being refused, and `still` is admitted by the same rule. Animated images share
  `providerSourceBytes` with image sequences on every host; each kept up to 256 MiB whatever the
  budget was.
- PDF and SVG: a raster image inside a document may hold 67,108,864 pixels (16,384 a side) instead
  of one canvas, so pages scanned at 600 dpi open. An OpenEXR file opens when only a part that is
  not shown is past the limits, and a Lottie is held to the layers one frame shows.
- `serve` answers up to 100,000 requests before it drains (1,000 before; `--max-requests`),
  `--max-memory-growth` counts from the first idle answer after the first renderer, and a host that
  retires for `threads-abandoned` ends as soon as every other request is answered.
- `serve` on Linux with an NVIDIA GPU opens a new GPU device before an export smaller than what its
  device has encoded through Vulkan, because the driver can hang there. That export starts about a
  second later.
- Hosts start and repeat faster: an unchanged local original or plugin file is read and hashed once
  per host, the first answer comes about 37 ms earlier, a Windows host starts without waiting for
  the test encodes of its GPU encoders, and compiled wasm plugins are kept in the plugin cache
  (`compiled/`, about 3.3 times the module's size).
- Still PNGs are written about 4 times faster: the same pixels, in files 12 to 14 percent larger in
  our measurements. An answer with attachments needs its own size in memory instead of twice that.
- Desktop video exports decode and mix their sound on a thread of their own, so `audioDecodeMs` and
  `audioMixMs` are work beside the frame loop. Resampling and the loudness measurement take about
  half the time or less, and streams that jump together (a loop, a seek, a cut on several tracks)
  decode at the same time.
- CPU renderer: 9 times less composite time for a full clip at its own size; glow, glint, shake and
  wave warp on a title 10 to 60 times faster, tap effects 4 to 9 times, warps 2 to 5 times, video
  with alpha 2 to 3 times, and blurs 2 to 4 times on processors with AVX2. Its pictures move by at
  most one 8-bit step.
- Text takes less time to draw: a 1080p caption about 3 times less, one moving letter of a 4K title
  about 5 times less.
- Clips sped up more than about 10 times export faster where the file has an index, on the desktop
  and on phones, and a late frame of a long animated GIF, APNG or WebP is decoded from a kept canvas
  near it.
- Remote media: readers of one object share the ranges in flight and keep their connections, and a
  read gives up after attempts in a row that brought nothing instead of after a count of all
  attempts. `prefer-copy` and `require-copy` read a source up to the last wanted picture: a 2 s copy
  out of a 93 MB file reads 7.3 MB. A copy refuses HEVC with an alpha or extra layer and a range
  with pictures an edit list hides; `prefer-copy` renders them.
- Edits and bakes take time in proportion to ranges, clips and samples. One whose result passes a
  document limit answers `INVALID_INPUT` with `result_too_large` or `too_many_clips` instead of
  `INTERNAL`. `alpha2/edit`: the head of a still, an adjustment or a generator without animation can
  always be lengthened, and `deferValidation` also leaves the matte and read-through refusals to its
  caller.
- `@alpha2-sh/editor`: removals are judged by the document a command ends with (`data_referenced`,
  `matte_source`), so deletes in one transaction are accepted in any order. Edits of large documents
  cost what they change, and opening a document with a large data set takes a seventh of the CPU
  time.
- `@alpha2-sh/editor`: a paused preview gives decoder frames back after 2 s (the clip on screen
  after 10 s) and closes spare decoders after 10 s, a title keeps only the pixels it covers, and
  proxies kept in the page's memory share 512 MiB (`resource_limit` past it).
- `@alpha2-sh/editor`: a media read that meets a lost connection, a short answer or a busy server is
  tried up to four times. Then the frame fails with `unreadable_media`, which no longer ends the
  preview worker.
- Previews in browsers and on phones compile the effects of a project while nothing plays, so a cut
  into an effect does not stall, and hold the picture while the sound is late instead of running
  ahead and jumping back. The first frame and the sound of the next clip are made ready before they
  are due.
- `EFFECT_ERROR` of a refused runtime effect names the reason on desktop, phone and browser alike,
  with lines and columns counted in the effect's body.
- Errors: `AUDIO_STREAM_MISSING` is final in browser exports. A source that cannot be read ends
  `extract` and `processPlugin` with its own code instead of `EXTRACTOR_FAILED` or `ALPHA2_ERROR`.
  Python: a cut download is `DOWNLOAD_FAILED`, not `CHECKSUM_MISMATCH`. A project that JSON cannot
  write is `Alpha2ProjectValidationError` (`Alpha2EditError` in `alpha2.edit.apply`).
- The diagnostic `normalized_delay` is reported once per animation, with `first_frame`, `frames` and
  the shortest `declared_ms`.
- Compose: a `trim_end` past the file ends at the file and is told. A box whose layout changes
  beside a picture compiles 14 to 23 times faster and may change over 18,000 frames (3,600 before).
- Python: a request writes and parses its project once, which takes 40 to 60 percent less client CPU
  time. An unrelated change of the environment no longer ends a warm host.
- Build and install messages ask for FFmpeg 8.1 or a later 8.x release, which the build has
  required.
- Phones: exports decode the next frame while the GPU draws the one before, as the frame budget
  allows, and mix the sound while they draw. A photo or held video picture is converted once instead
  of for every frame, a reversed clip is decoded about once, finished pictures are kept between
  frames, 10-bit exports on Apple systems draw into the encoder's buffers, and Android opens one GPU
  device instead of two.
- Phones: exports, stills and frames answer the code of a source's failure (`INVALID_INPUT`,
  `MISSING_INPUT`, `GPU_DEVICE_LOST`) instead of `ALPHA2_ERROR`.
- Phones: `events()` gives a slow reader the latest frame, levels and failure instead of all of them
  late. `Playing(sounding)` is also sent when the sound starts or stops, a preview without sound
  says why in `lastError()` and `Failed`, and `positionTicks()` of a sounding preview is the
  position heard.
- Previews on phones, and in browsers under `"continue-small-gaps"`, settle their effects sooner
  after a seek; the sound may differ from the export by less than -120 dB there. Exports are
  unchanged.

### First-party plugins

- New versions: `alpha2.track` 2.0.0, `alpha2.transcribe` 1.3.0, `alpha2.faces` 1.1.0,
  `alpha2.object` 1.0.2, `alpha2.silence` 1.2.3, `alpha2.matte` 1.1.1 and `alpha2.denoise` 1.0.2.
  `alpha2.beats` 1.0.1 and `alpha2.scenes` 1.0.2 are unchanged.
- `alpha2.track` (breaking): the output `correction`, which holds the picked box still as a clip's
  `visual.correction`, replaces `motion`, which doubled the shake when it was bound as described.
  The descriptor's version is 2; a request with `"version": 1` or an output `motion` is refused.
  Data made as `motion` stays in projects as it is: run the plugin again and bind `correction`.
- `alpha2.transcribe`: text of languages written without spaces (Japanese, Chinese, Thai and others)
  comes in timed pieces of about one character. A repeated or slightly different word where two
  windows meet is written once, and nothing is written where nothing is heard. 300 s of speech take
  15 to 18 encoder runs instead of 23.
- `alpha2.faces`: a face missed for up to about a second keeps its place between the detections
  around it (`present` 1, `score` 0). Detection runs on up to four threads (35.6 to 24.3 ms a
  frame).
- `alpha2.faces` and `alpha2.object` keep their tracks at low and fractional sampling rates.
- `alpha2.silence` reports long pauses the model is unsure about.
- `alpha2.matte` takes less time for the same output, and `alpha2.denoise` in `high` enhances the
  channels in parallel, with the same output (stereo about 2.1 times faster, 5.1 about 2.7 times).

### Fixed

- Files joined without encoding, whose parts have their own sample description, decode pictures and
  sound right past the join on the desktop and on phones, on the GPU too, and a seek behind it
  works. A browser refuses a video whose parts have different coding settings with that reason, not
  as a codec it cannot decode.
- A project with more video layers in a frame than the decoder surface budget exports: the smallest
  sources decode in software. With `hardware-required` it is refused before output
  (`RESOURCE_LIMIT`, stage `decoder-surfaces`). A cut after a reversed clip decodes on the GPU
  again.
- `tolerant` goes on after a damaged AV1 picture that the decoder reports as out of memory.
- `alpha2 transcode` no longer moves color by half a pixel.
- Linux: an export with several hardware-decoded videos could stand still, and one whose GPU
  submission the driver refused waited without end. A decoded picture could be given back to the
  decoder while a large frame still read it.
- A GPU device lost during an export or in `serve` ended the process without an answer. It is now
  `GPU_DEVICE_LOST`, and `serve` retires. An export's last check no longer times out because of
  another export on the same host.
- GPU loss in browsers and on phones: a loss after a pause, or whose completions came late, is no
  longer reported as hung or blamed on the running work; a preview and an export that lose the GPU
  to one reset count one loss, so the page stays on the GPU; and an export frame the browser rejects
  fails with its validation error.
- An export at 5K to 8K where only the GPU path can encode no longer fails on the default frame
  budget. A picture the GPU encoder refuses restarts an `auto` export on the readback path on Linux
  and macOS too, and the error names the call, the frame and the adapter.
- `muxWriteMs` counts the writes of the GPU encode path, the error for an unknown video codec lists
  every codec, and an output path that is a broken link is refused before the export starts.
- A cancel stops an export until its file is moved into place, and stops `conform`, media reads and
  hashes, animated images, documents, plugin downloads and plugin compiles. An export that had
  finished when its cancel arrived returns its result. A browser export ends at once while a media
  server does not answer, a phone export always ends as `Aborted`, and an aborted plugin run always
  rejects with `ABORTED`.
- Hosts: an export ends with `DECODE_STALLED` when a file of an SVG, PDF, Lottie or LaTeX source
  stops answering. An export or extraction that fails for its own reason while the host retires
  keeps its error code instead of `HOST_STALLED` or `GPU_DEVICE_LOST`. The host says why it could
  not start its command thread.
- Node, Python: a cancel sent just after a request started no longer ends the host, and a request
  whose host exited after its first progress message is not run a second time.
- Hosts: a request answers `RESOURCE_LIMIT` when the system refuses a thread, or when it comes near
  a cgroup limit, instead of ending the host. A request that waits for a slot does not start the GPU
  after a cancel. `draining` is sent on termination also when another message is on its way.
- Plugins: a slow download is no longer taken for a stalled request, two hosts can share a plugin
  cache, a plugin worker starts after the host's program file was replaced on Linux, and two
  requests that define an effect and a resource differently no longer wait for each other without
  end.
- Python: one request of other modes no longer ends every idle host. Node, Python: a host that dies
  during a request is no longer reported as `HOST_LOAD_FAILED` or `GPU_INIT_FAILED` because of words
  in its log.
- The Node installer no longer installs files cut by a full disk. `alpha2-node diagnose` and the MCP
  server read UTF-16 and marked UTF-8 files, `--output` prints the report before it writes, and
  `python -m alpha2 diagnose --json` can be parsed whatever the console's code page is. Python:
  `enum` and `const` of a params schema take `1` for `1.0`, and the documents of one
  `ProjectBuilder` no longer share parts.
- After a seek MP3 and HE-AAC sound as they do when played from the start, on every host, and
  low-rate MP3 and HE-AAC have no holes every two seconds in browsers.
- Apple systems: E-AC-3 packets of several short frames play whole, and HE-AAC that is not marked as
  such plays with its treble and in stereo. Android: MP3 sound is no longer 12 ms early.
- Android, iOS: a recording that every decoder of the device calls unsupported fails with
  `Unsupported` also when one says so only at its first picture; it was `ALPHA2_ERROR`.
- OpenGL on Mesa's software renderer: a picture read back with 8-bit intermediates is no longer an
  earlier one.
- The browser's preview keeps its own loudness after a normalized export, an export that starts
  after zero with a reverb stays within its memory budget, and channel maps no longer leak memory in
  a running host.
- A packet copy whose source cannot be read fails with the source's code (`MEDIA_*`) and phase
  `decode`, not with `COPY_INELIGIBLE` or a silent render. `details.status` holds the last HTTP
  status and `details.source` the source of a remote failure in every request. A remote photo whose
  header could not be read was drawn upright; it fails now.
- A read error while a file is measured is reported and measured again by the next request; the file
  could get a shorter length or a wrong frame rate.
- Media imported in the browser matches itself on a desktop or phone host: length, cropped size,
  HE-AAC sound. A file with damaged times no longer fails the import, and a fingerprint mismatch
  names what differs.
- Linux: a picture that an NVIDIA GPU's decoder reports as damaged fails a `strict` decode and is
  skipped by a `tolerant` one; it was shown as if it were whole. A change of resolution in a file
  decoded through Vulkan no longer crashes. On Windows, D3D12 encoders that work are no longer
  refused.
- A decoder that outlived a cancel reaches the end of WebM, Ogg, FLAC and MPEG-TS files again
  instead of failing there.
- VP9 in BT.601 or BT.2020 without stated primaries reads those of its standard, and an MP4 track
  without a channel layout no longer takes the speakers of another track. A still decodes only the
  pictures it shows, and a damaged picture reports what stopped the decoder.
- A layer that fills the canvas no longer lets the picture beneath through in its last column.
  Layout content laid out outside the canvas and moved or scrolled into it is shown whole, text with
  a blend mode too.
- A layout box with opacity, scale or rotation around a text with shadows acts as one picture, and a
  box after a shadowed text is no longer drawn under the shadow. A caption whose highlighted word
  was split again no longer shows the old picture.
- The transitions `rolls` and the four `split-slide` ones build on DirectX 12 GPUs without
  double-precision support. A pipeline the device refuses is named with the driver's message and not
  built again in every frame.
- Shadows, feathered masks, static shapes, settled animated text and stills under a time effect at
  speed 0 are no longer drawn again in every frame.
- Browsers: frames of many pictures (17 phone photos in a 1080p frame) draw, export and extract
  instead of growing the page without end or failing. A project larger than the GPU's largest
  texture falls back to the CPU renderer in mode `auto`.
- Safari: BT.601 and HLG files, non-square pixels and transparent frames have the right colors and
  shapes, and transparent frames no longer show pictures drawn before them. VP8 and VP9 files with
  alpha keep their color tags and pixel shape in every browser.
- Browsers: scrubbing no longer decodes every picture it passes, a split clip keeps its decoder, a
  clip opens again after a failed read, and element seeks show the frame at the asked time.
- Firefox: seeks, exports from the middle of a source, thumbnails and extraction show the right
  pictures of an H.264 file with open GOPs. They came a few pictures late, and the last ones of the
  file were missing.
- `@alpha2-sh/editor`: a video the browser says it decodes but cannot is refused at import as
  `unsupported_media`, not `unreadable_media`.
- Browser exports: one whose wasm module trapped fails as `DEFECT` with its frame, not as `UNKNOWN`,
  one without video then discards its files too, and one whose sink refuses its options releases the
  output stream. A preview worker busy with a long project load is no longer given up because
  requests wait behind it.
- `@alpha2-sh/editor`: a pause leaves the frame at the playhead on screen, also after an edit;
  editing a title or deleting media does not stop playback; Play resumes an output that Safari
  interrupted; a crashed preview engine is replaced once; and a listener that throws no longer fails
  an export, a proxy or `dispose()`.
- `@alpha2-sh/editor`: `removeProxies` removes a proxy the preview shows, also one that stands in
  for an offline original, and a plugin's lazy files are fetched with the caller's `fetch`.
- `@alpha2-sh/editor`: paste keeps transitions, mattes, node positions and names, and bindings that
  read through a copied clip; a copied track keeps the layout of its shared compositions; ungrouping
  keeps bindings to an inner node; a range marker that ends where time is inserted keeps its length;
  and graph presets name the effects, resources and data sets they use.
- `@alpha2-sh/editor`: hiding a track works when captions take their words from it, and a hidden
  track no longer makes playback or an export longer. Linked picture and sound can be deleted with a
  ripple under sync locks, and generators with a LUT work.
- Edits: a cut of a looped clip that would start a part inside a fade is refused (`in_fade`) or
  skipped, `remove_ranges` with two ranges inside one transition leaves no frames without a clip, an
  inverted removal keeps what lies outside the target, and `pathToKeys` moves along a loop that ends
  where it starts.
- `bake` keys a value over every time its composition is shown at, also through groups, composition
  sources and scaled clips, and follows the data across the shutter of motion-blurred clips. A lost
  sample of a `linear` data set holds its value across a cut.
- Compose: `at` and `duration` count for the content of a mask or matte, a matte's `by`, a masked
  adjustment and an effect's image input, and `at` for the body. A captioned video ends with its
  video, slides and captioned videos play `enter` and `exit`, and an entrance or exit keeps its
  curve over every clip it spans.
- Compose: music that ducks under one node of a sequence comes back up for the next one. A node
  shorter than its fades shows as far as both let it (a text of 1 s with `fade: 1` was never seen).
  An item `opacity` or `translate` no longer takes an entrance away without a word. `compile`,
  `diagnose` and `lint` agree on a template node inside a parameter's default.
- Compose: `before` and `after` repeat wherever keys are written, captions of different looks no
  longer merge into one track, `duck_under` finds sound inside a group, a rounded area no longer
  refuses a box in a grid, a picture in a box is cut by the padding box, and text is measured with
  every face of a font file.
- Compose, `diagnose`: a wrong color, size, stop or box child is answered at its place with the
  forms it takes, an unknown field of a box gets a rename, and a repeated map key, a misspelt
  gradient field and a wrong grid line are told where they are. `lint` no longer reports audio clips
  between frames or shorter than a frame.
- Clips and cues built from seconds meet; an end can differ by one tick from 0.13.0. SRT and WebVTT
  import reads cues without the blank line between them. The TypeScript validator reads `null` in an
  optional field as absent and accepts an `aspect_ratio` of 0.0001, as the engine does.
- Phones: the preview's picture no longer runs ahead of its sound; it sounds again after the sound
  moved to another output, sounds at 44.1 and 96 kHz on an iPhone, and plays both sides on an output
  with one channel.
- Phones: a preview plays over cuts, jumps inside one file and loops without a gap or a standing
  picture, and no longer goes silent after a seek with many tracks and a long effect. Adding,
  removing or splitting a clip without effects while playing keeps the effects' tails.
- Phones: a pause in the last frame shows that frame, trim and slip drags show pictures while they
  move, a seek between two updates is not lost, and playing backwards goes on after an update
  shortens the timeline.
- Phones: a preview opens a new GPU device after the driver lost its own; it stayed black and could
  end the app. `stills` and `frames` go on after one such loss, and an export fails when the GPU is
  lost after its last frame.
- Phones: a hardware decoder that stops answering is replaced by the software one, extractors and
  plugins get the pictures of 10-bit HEVC, a decoder buffer that fails to import on Android is
  decoded into memory, and time an app spends frozen no longer ends a decode.
- Phones: exports no longer fail when a second layer starts under a small frame budget, an explicit
  range works on an empty timeline, a fragmented MP4 cut inside a fragment opens with the fragments
  before it, a frame strip reaches the last picture of a video that starts late, and a
  `FramesListener` may call `stills`.

## [0.13.0] - 2026-12-26

### Breaking

- `@alpha2-sh/editor`: the `./native-client` entry (`createNativeClient`) is removed. Export through
  a server of your own with `ExportJob` and an `ExportBackend` over `bridge.nativeAssets()`;
  `NativeAsset` is exported from `./browser`.
- `alpha2`: `failureClassOfHttpStatus` is removed.
- Compose: the canvas presets are `1080p` (the default), `4k`, `720p`, `vertical`, `square` and
  `portrait`. `youtube-1080p`, `youtube-4k`, `youtube-720p`, `shorts`, `reels`, `tiktok` and
  `landscape` are refused.
- `@alpha2-sh/editor`: import thumbnails are at most 160 pixels wide (still images and videos were
  168) and never larger than the picture. `BrowserMediaAdapter.stage` and `stageSequence` receive a
  `ThumbnailOption` (`boolean | { width }`).
- Rust: `alpha2_text::TextRasterRequest`, `alpha2_model::{TextStyle, TextStylePatch,
  LayoutTextStyle, LayoutNode}` and `alpha2_eval::EvaluatedText` have a new public field,
  `embolden`.
- Rust: `OpenAudio` in `alpha2-host-pipeline` is an `Arc<dyn Fn + Send + Sync>` instead of a
  `Box<dyn FnMut + Send>`, and `PreviewAudio::replace` takes a `Fn + Send + Sync` rebind, which runs
  on the sources of each mix.

### Added

- Text styles, caption style patches, layout text styles and `WasmTextRasterizer` requests take
  `embolden`, from 0 (the default) to 0.1 (`MAX_EMBOLDEN`): how far each glyph's outline is grown on
  every side, as a fraction of the font size, on top of a synthesized bold. Advances and line breaks
  do not change, and color and bitmap glyphs are drawn as they are.
- `@alpha2-sh/editor`: the browser `startExport` takes `hostAudio` (`ExportHostAudio`,
  `ExportHostAudioReader`): the host mixes the sound and the export reads it in blocks. It cannot be
  combined with `loudness`, `stems` or `video: false`.
- `@alpha2-sh/editor`: `importFiles`, `relink`, `importSequence` and `relinkSequence` take
  `thumbnail: true | false | { width }` (1 to 16384). Another value rejects with
  `invalid_thumbnail`.
- `@alpha2-sh/editor`: `generateProxy(id, { longEdge })` sets the proxy's longer edge (2 to 16384,
  default 960); another value rejects with `invalid_proxy_long_edge`. One proxy is kept per
  original: another size replaces it, or rejects with `proxy_in_use` while another page, an export,
  a running `nativeAssets` call or playback reads it, or while it stands in for an offline source
  with the same media.
- `@alpha2-sh/editor/browser` exports `requireExportFrameRate`.
- `alpha2/mediabunny`: `MediabunnyVideoInput` lets the decoders of one file share its container, and
  `MediabunnyVideoDecoder.refill` takes `onNearest`.
- `alpha2`: `FrameSupply.upcomingNeeds` (`UpcomingNeed`) lists the reads that start before a later
  tick; `FrameSupply.render` takes `onProvisional` and `signal` (`FrameRenderOptions`), and its
  decoders receive `onNearest` and `signal` (`FrameSupplyDecodeOptions`). `RangeReader.keepsBytes`
  marks a reader that keeps what it read.
- `@alpha2-sh/editor`: `WorkerPreview` has `warmFile` (`RangeBlock`) and `dropFile`, and its `seek`
  takes `onProvisional`.
- Rust: `AudioRenderer::begin_settling`, `settling_needs` and `step_settling` (`AudioSettling`) in
  `alpha2-engine` replay the settling history before a sample one block at a time, with the samples
  `render` gives; `EngineProject::has_audio_graph_of` compares audio graphs. `alpha2-host-pipeline`
  has `WindowedAudioSources::fork`, `ProjectAudioSources::fork` and
  `PreviewAudio::take_replacement_error`.

### Changed

- `alpha2`: under `setAudioContinuity("continue-small-gaps")`, `loadProject` keeps the state of the
  audio effects when the audio graph is unchanged, instead of replaying up to 30 s of history. Call
  `resetAudio` to clear it. `"exact"` and exports are unchanged.
- `@alpha2-sh/editor`: an edit during playback plays on instead of restarting the sound; it is heard
  after what is already buffered (under 0.5 s). An edit of the sample rate or frame rate still
  restarts playback from the playhead.
- `@alpha2-sh/editor`: a seek far past a keyframe shows the keyframe first, then the exact frame,
  and a newer seek stops the decode it left behind.
- `@alpha2-sh/editor`: playback opens and seeks the decoder of a clip before its cut, and the clips
  of one source share its container. The preview worker starts together with the main renderer.
- `@alpha2-sh/editor`: media imported by URL is kept in memory in bounded blocks and read ahead
  during playback.
- `@alpha2-sh/editor`: thumbnails of vector files (SVG, Lottie, PDF) are rendered in the picture's
  own shape instead of fitted into 160x90, and `thumbnail: false` also applies to still images,
  vector files and sequences.

### Fixed

- Mobile preview: an update that changes the audio graph while playing (an effect, a clip, routing,
  mute or solo) no longer drops the sound out. The new mix settles beside the playing one and fades
  in over 5 ms, also while further updates keep arriving. When the new audio does not mix, the old
  one plays on and the player reports it once (`last_error`, `Failed` event).
- Mobile preview: a source relinked by an update that another update follows at once is no longer
  played from its old file.
- `@alpha2-sh/editor`: importing a video that WebCodecs decodes no longer loads it in a media
  element, which could wait 10 s. Its thumbnail comes from the decoder and its duration from the
  container. A cancelled import rejects while it probes.
- `@alpha2-sh/editor`: dragging a control while playing no longer drops the sound, and an edit made
  while Play was starting no longer leaves playback silent.
- `@alpha2-sh/editor`: undoing or cancelling an edit while the preview is still loading it no longer
  leaves the edit on screen and in the sound, and undoing the removal of all content shows the
  picture again.
- `@alpha2-sh/editor`: a frame rate or sample rate edit followed at once by `setPreviewScale` or
  `setPreviewShutterSamples` no longer leaves playback silent.
- `@alpha2-sh/editor`: pausing right after a seek, before its frame was drawn, no longer leaves
  another frame on screen; that seek now draws its frame and resolves to `true`.
- `alpha2/mediabunny`: after jumps back and forth, `MediabunnyVideoDecoder` could answer a request
  with another frame, or give the wrong `following` frame.
- `@alpha2-sh/editor`: `videoQuality` of `startExport` and `videoEncoders` is typed as what it
  takes, `{ bitrate, mode?, quantizer? }` included.

## [0.12.0] - 2026-12-20

### Breaking

- `alpha2/plugins`: `loadPlugin(binding, manifest, sha256, options)` and
  `parsePluginManifest(binding, text)` take the engine wasm binding (`alpha2/wasm`) first, and the
  binding provides `preparePluginModule`. The manifest and the artifact's descriptor are read by
  the engine's reader, as native loaders read them.
- Wasm plugins: native and browser loaders accept one feature set, WebAssembly 2.0 (SIMD128
  included), tail calls and extended constant expressions. Modules using exceptions, typed
  function references, GC, `externref` or wide arithmetic, which native loaders accepted, are
  refused there too with `PLUGIN_UNSUPPORTED_FEATURE`.
- `alpha2.matte`: the matte has the input frame's size (each side rounded down to even) instead of
  the model's 256x256 or 256x144, and its grays are sRGB-encoded coverage (coverage 0.5 is code
  188), so a `luma` matte reads the probabilities as coverage; `quality` picks the model's detail
  and speed only. Projects that compensated with a non-uniform matte scale should drop it.
- Projects: the `offset` of the built-in generators `alpha2.generator.checkerboard`,
  `alpha2.generator.grid`, `alpha2.generator.fractal-noise` and `alpha2.generator.cellular-noise`
  is limited to -10000 to 10000 in each component; `line_clamp.max_lines` must be at least 1; a
  word's `speaker` is 1 to 64 bytes (`MAX_CAPTION_NAME_BYTES`), as a caption cue's speaker; a
  recorded fingerprint duration past 2^53-1 ticks is refused as any time is. Projects outside
  these bounds are refused.
- Audio: `probeAudioDecode(name, track, declared, description, binding)` takes the track's decoder
  description before the binding. A channel map naming a channel the stream lacks, or an audio
  block whose speakers do not match its planes, fails the render with `INVALID_INPUT`
  (`EngineError::AudioMisfit`) instead of reading as a missing source. `planLoudnessNormalization`
  throws for a non-finite target or ceiling.
- `alpha2/mediabunny`: `tenBitCodecString(codec, picture)` takes the picture (`TenBitPicture`:
  width, height, bitrate and an optional frame rate) and declares the lowest VP9, AV1 or HEVC
  level that holds it instead of one fixed level; `canEncodePixels(codec, pixels, picture)` needs
  that picture for a 10-bit probe; `MediabunnySink` takes `videoSize`, required for 10-bit video
  without `videoCodecString`.
- Curves: `insertKey` (TypeScript, wasm, mobile, services) takes an optional accepted range
  (`range?: { min?, max? }`; Rust `insert_key(animation, time, accepted: Domain)`), and
  `insertTimeKey` a required clip source range (`sourceRange`; Rust
  `insert_time_key(curve, time, source: TimeRange)`). Both refuse a cut whose added keyframes leave
  that range (`CurveError::OutsideRange`) instead of adding a keyframe the project refuses.
- `alpha2/captions`: `trimCue` keeps the runs said outside the kept range, without a time, instead
  of dropping them; `splitCue` gives each half only the runs said in it plus the untimed runs, and
  throws a `RangeError` when a half would have none.
- `alpha2/edit`: a sync track id that names no track is refused (`unknown_track`). The wasm
  geometry, curve and time curve services refuse non-finite, fractional or out-of-range sizes,
  counts, frame rates and points.
- `documentKind` (TypeScript) and `document_kind` (Python): either `schema_version` or `timeline`
  makes a document a project.
- `alpha2/text`: `OffscreenTextRasterizer` takes the engine's `textBreaks` binding, so rasterizing
  text needs the `textBreaks` option; the editor's `assetDecisions` binding type includes it.
- `@alpha2-sh/editor`: `sequenceEnd` is removed (use `projectEnd` from `alpha2/project`), and
  `executeEditResult(document, applied, { request, then })` takes the edit request, so a
  `remove_ranges` that ripples the timeline moves the markers after each removed range.
- Mobile bindings (`alpha2-mobile`): `PlayerListener` gains a required `onEnd()` (`on_end`),
  called once after a listener's last event when it is replaced, cleared or the player ends;
  `Player.setListener` returns a token (`UInt64` in Swift, `ULong` in Kotlin), and
  `Player.clearListener(token)` clears only that listener.
- Rust: `alpha2_native::AudioStreamConfig.channels` and `AvEncodeConfig.audio_channels` are
  `speakers` and `audio_speakers` (`SpeakerLayout`), and `alpha2_ffmpeg_bridge::audio_frame` takes
  the channel layout.
- Rust: `alpha2-host-protocol` drops its `effect-requests` feature; the effect request types live
  in `alpha2_engine::effect_request` (re-exported by `alpha2_host_protocol::requests`). Unknown
  fields in a runtime effect definition's resources and parameters are refused.
- Rust: `Project::for_each_bus_value_mut` passes each value's accepted `Domain` to its visitor
  (`BusVisit`); `LayoutNode.image`, `border`, `inset` and `clip_path` are `Option<Box<_>>`;
  `alpha2_diagnose::read::Read.incomplete` is the innermost cut (`Option<Path>`), beside a new
  `Read.dropped`, and `CheckOptions.incomplete` and `Judged.incomplete` are `Option<&Path>`.
- Rust: `alpha2_native_gpu::AhbImportError` (Android) is an enum (`Refused`,
  `Failed { step, result }`, `TimedOut`, `Other`) with `fault()`. In `alpha2-host-pipeline`,
  `SurfaceImport::prepare` returns `SurfaceImportError` (`Refused` or `Failed { fault, message }`),
  and `SurfaceImport::note_fallback`, `SourceFrames::switch_to_memory` and
  `VideoBackends::open_memory` are new trait methods with defaults.
- wasm: the `videoFrameCopy` getter of `WebEffectRegistry` is removed; `uploadPresentedVideoFrame`
  always draws the frame on a 2D canvas before the GPU copy.

### Security

- Updated `wasmtime` from 50.0.4 to 50.0.5 (RUSTSEC-2026-0691, RUSTSEC-2026-0692 and
  RUSTSEC-2026-0693) in the workspace, fuzz and mobile bundle lockfiles.
- Browser `loadPlugin` refuses relaxed SIMD, a second memory, 64-bit memory and tables past
  1,048,576 elements as native loaders do, and writes the memory cap into the module so a call
  cannot grow memory past `memoryBytes`; a memory that starts past it fails with `PLUGIN_LIMIT`.
- Browser plugins: a size query or read of a supplied directory file past its slot's `max_bytes`
  or 2 GiB fails the call with `PLUGIN_RESOURCE_INVALID` (`too_large`), as natively; a latched
  read failure answers no further sizes, and such files are not read into memory ahead of time.
  Browser plugin manifests with `?` or `#` in a relative path, or an integer field written as a
  float (`4.0`, `4e0`), are refused with `PLUGIN_LOAD_FAILED`, as every native loader refuses them.
- Host: a provider resource or image sequence frame file past 256 MiB (`MAX_RESOURCE_BYTES`), or a
  path that is not a regular file, is refused before it is read or opened. On iOS and Android a
  still over 576 MiB is refused before it is read, and probing a still reads only its headers and
  at most 64 KiB of Exif; an image sequence's first frame is read up to the 256 MiB provider
  limit, as on the desktop. An animated WebP or an over-limit still probes as `unsupported`
  rather than `unreadable`.
- SVG: path points and gradient stops are charged for every `<use>` copy and every painting
  element, and a document whose converted paths and stops would hold more than 256 MiB is refused
  (`Budget`); a `<use>` that copies itself through another element is refused (`Malformed`). The
  drawing budget clamps nested layers, pattern tiles, `feImage` content and nested SVG images where
  `resvg` draws them, so filters in layers nested left of or above the canvas are counted.
- SVG and Lottie: gradient fills and strokes are charged per stop in the drawing budget (a
  1,000-stop full-canvas fill costs about 84 fills), and Lottie gradients whose color and alpha
  stops take more than 2^24 steps to import are refused. Lottie charges each layer its parent
  chain, refusing a frame past 2,000,000 transform evaluations; its unsupported-feature scan is
  linear in the document, and the dotLottie directory guard checks every end record and ZIP64
  record the ZIP reader could use.
- PDF: image filters and decode parameters are read as the renderer reads them (inline
  abbreviations, parameter arrays, `DP`), images behind another filter are sized from their own
  coded data, and what those filters decode counts toward the page's decode limit; an image codec
  followed by another filter is refused. OpenEXR: a part whose data window decodes to more than
  1 GiB across all its channels is refused before it is read.
- Text: animated underlines and strikeouts are sized and counted against the frame and tile
  budgets before they are drawn; fonts whose COLR base glyph list is not sorted are refused, and
  color glyph paintings are counted at the memory their layers and clips take. A text whose
  strokes would take more than 2^29 taps (raster pixels, or each animated character's, times
  `2 * ceil(r + 0.5) + 1` per stroke reaching `r` pixels) fails as too large; stroke outlines are
  drawn faster, byte for byte the same.
- Media readers: the Matroska reader keeps at most about a million cluster positions, thinning
  them evenly (seeks land on the same keyframe); a Matroska seek whose track has no block after an
  earlier cluster no longer rereads the rest of the file once per cluster; the browser's Matroska
  header walk counts elements across all its levels and its MP4 `moov` search counts top-level
  boxes; HEVC and AV1 parameter-set reading refuses a skip past the end of the data and an
  out-of-range picture order count length.
- Documents: deeply nested layout and shape trees no longer overflow a small thread stack while
  parsing (nesting past the limit is refused by validation as before); compose interpolation is
  refused before it builds a string past the binding's value budget; long canvas-space,
  started-node and looping or curved line-break bakes are refused as too many keyframes as soon as
  they pass the limit; lint merges shown spans, staying linear in clips and nodes.
- Diagnostics: the JSON reader keeps at most 1000 recoveries (and only while their path keys fit
  the text's size), counting the rest in `omitted`, and fix mode applies at most 1000 fixes in
  all. A string with raw control characters or `\'` escapes gets one whole-string fix, and none
  when it also holds an unknown escape or a lone surrogate. Listing a namespace's ids is linear.

### Added

- Host protocol: the code `HOST_STALLED`. A request stopped by a retiring host answers by what it
  left: `HOST_RETIRING` only when it published nothing (the only code clients resend); `extract`,
  a canceled export, and a `still` or `processPlugin` with outputs in place answer
  `GPU_DEVICE_LOST` (`device-lost`) or `HOST_STALLED` (`threads-abandoned`), with
  `details.hostRetiring` and `details.outputsInPlace`.
- Host: `capabilities.decode.alpha` lists the tested alpha decoders (`ffv1`, `gif`, `png`,
  `prores`, `qtrle`, `rawvideo`, `vp9`) the linked FFmpeg has.
- `@alpha2-sh/node` and Python client options for the remote cache budget (`remoteCacheBytes`,
  `remote_cache_bytes`), the extract step timeout (`extractStepTimeoutMs`,
  `extract_step_timeout`), and the plugin call timeout, memory limit and private addresses
  (`plugins.callTimeoutMs`, `memoryLimitBytes`, `privateAddresses`; Python `call_timeout`,
  `memory_limit_bytes`, `private_addresses`).
- Python: `python -m alpha2 export --overwrite`.
- `alpha2/layout` and the Python layout helpers take the own-text fields `font_size_fit`,
  `line_clamp`, `text_animators`, `text_animator_grouping` and `text_animator_pivot`.
- Editor: browser exports take `loudness` and report `report.loudness`; `alpha2/loudness` gains
  `validateLoudnessTarget`, `normalizeExportLoudness` and `finishExportLoudness`; the wasm engine
  meters output loudness (`setOutputLoudnessMetering`, `outputLoudnessReport`).
- Edit reports name the caption cues an operation removed: `report.cues` (`[{ track, removed }]`,
  ascending indexes into the track's old cue list), omitted when none (`alpha2/apply-edit`
  `EditReport.cues`, Rust `EditReport::cues` and `CuesRemoved`).
- `alpha2/project`: `projectEnd(project)`, the end of the program as the engine's project extent,
  and `MAX_BLOCK_ELLIPSIS_BYTES` (also in `schema/project-limits.v1.json`). `alpha2/edit`:
  `shiftClip` and `shiftTransition`. `@alpha2-sh/editor`: `graph.port.remove` and
  `graph.port.rename` commands. wasm: `textBreaks` (paragraphs, break opportunities and hanging
  white space of the portable host).
- `alpha2/text`: `TextRasterResult` reports its four `margins`; an animated text raster grows only
  on the side a moved character or box reaches past the box.
- Audio: `alpha2_container::aac_parametric_stereo` and `ParametricStereo`, wasm
  `aacParametricStereo`, and `alpha2_ffmpeg_bridge::codec_supports_channel_layout`.
- Mobile: extract and process requests take image sequence frames and provider resources
  (`frames`, `resources`); capabilities `media.containers` always lists `wav`; `events()` streams
  (Swift `AsyncStream`, Kotlin `Flow`) finish when a newer stream replaces them or the player
  ends.
- Rust: `alpha2_engine::AudioMisfit`, `alpha2_model::{BusVisit, LAYOUT_CONTENT_FIELDS,
  easing_points_slope_before}`, `CubicBezier::output_range`,
  `alpha2_extensions::MAX_RESOURCE_BYTES`, `alpha2_host_pipeline::providers::read_resource`,
  `alpha2_host_protocol::still_entries`, `alpha2_eval::RunClock`, `alpha2_text::{paragraphs,
  break_opportunities, hangs, dilation_taps, drawn_boxes, MAX_DILATION_TAPS, MAX_RASTER_BYTES}`,
  `alpha2_host_media::video_stream::VideoStream::switch_to_memory` and
  `alpha2_native_gpu::MetalImportError::fault()` (Apple).
- Releases publish `alpha2-android-<version>[-plugins]-symbols.zip`, the unstripped Android native
  libraries for symbolicating crashes, listed in `checksums.sha256` and covered by the build
  attestation.
- Editor: `importFiles` takes `contentHash: false` (fingerprints without `content_sha256`, so a
  file is not read whole) and `thumbnail: false` (no video picture decoded), and the media
  adapter's `stage` takes the same options; `createBrowserBridge` takes `waveforms: false` to
  derive no waveform peaks after imports.
- Editor: the `clip.replace` command replaces one clip in place with every field given.
- Editor: the preview worker loads the engine module the page compiled instead of fetching and
  compiling the wasm again (`WasmModule` takes a `compile` option and keeps the `module` it ran;
  `compileWasm` in `alpha2/wasm-module`).

### Changed

- First-party plugins: new versions of the seven plugins that changed (`alpha2.matte` `1.1.0`,
  `alpha2.silence` `1.2.2`, `alpha2.transcribe` `1.2.2`, `alpha2.track` `1.0.2`, `alpha2.object`
  `1.0.1`, `alpha2.faces` `1.0.1`, `alpha2.denoise` `1.0.1`; their packs require engine `0.12.0`
  or later). `alpha2.beats` `1.0.1` and `alpha2.scenes` `1.0.2` are unchanged.
- `alpha2.silence` refuses backward passes, and a run whose passes start inside the range reports
  no silence before the first delivered audio. `alpha2.transcribe` transcribes only audio its
  passes delivered: overlapping passes no longer trigger a window early, windows no pass reached
  are skipped, and words stay inside delivered audio.
- `alpha2.track` emits its samples at the end of the run and thins them (every k-th frame) instead
  of failing when a range holds more frames than one data set. `alpha2.object` `classes` drops a
  detection whose best class is not listed instead of relabeling it as the best listed class.
  `alpha2.denoise` fast quality keeps the peaks of sources above full scale (no clamp to
  [-1, 1]). `alpha2.faces` fetches `landmarks.tflite` only when `contours` is on.
- `alpha2.faces`, `alpha2.matte` and `alpha2.object` treat a non-finite model output as nothing
  found instead of failing the run (faces: the face is dropped or its outline collapsed to its
  center; matte: background; object: the frame counts as lost).
- Plugins: client extractor emits (host `extract.ack`, browser and mobile steps) refuse unknown
  keys and mistyped optional fields, naming the field (`null` still reads as absent); a wasm
  plugin whose `describe` traps fails with `PLUGIN_TRAPPED`, or `PLUGIN_LIMIT` past its memory,
  table or time bound, on native and in the browser, instead of `PLUGIN_DESCRIPTOR_MISMATCH`; a
  source-channel processor runs over sources of up to 24 channels (audio block records take up to
  24 channels, the engine's limit); `alpha2-plugin-pack` refuses a subdirectory or other non-file
  under `resources/`.
- `alpha2-host export` and `conform` refuse each other's flags, naming the command and the flag;
  `conform` takes `--frames`, `--resource` and `--video-decode`. `compile` applies the request's
  `theme` without templates.
- `processPlugin` claims its outputs before the plugin loads, so an existing output, an output in
  use or a missing folder is refused before the processor runs.
- The export fault-injection variables and `ALPHA2_EXPORT_VIDEO_BITRATE` are read only by hosts
  built with the `test-hooks` feature; release hosts ignore them. `ALPHA2_DETERMINISTIC_ENCODE=1`
  is documented: byte-identical software AV1 at the cost of speed. `docs/native.md` lists the
  environment variables.
- `@alpha2-sh/node` and Python clients check stills without sources and audio-only exports as the
  host checks them, ask a quarantined binary again until it passes, and `alpha2-node diagnose`
  exits 2 when the client cannot start; the Python MCP tools check argument names and types.
- Mobile: stills follow the host's entry rules; every stem and the main output are sealed before
  any moves into place, and a later move that fails names the stems already in place; `Failed`
  events coalesce like frame and level events, and a full event queue never drops `Playing`,
  `Paused` or `Ended`.
- A `color_metadata` on a non-video source is no longer applied on mobile and in the browser
  (`sourceColorMetadata` answers `undefined` and `hdrSource` `false` for it), as the schema says
  stills are sRGB code values.
- An export that cuts between parts of one recording hands the finished clip's decoder to the
  next clip of that source instead of opening the file again and seeking from a keyframe, on the
  desktop host and on mobile; with several decode shards the next clip is placed on the shard
  holding that decoder. The output is unchanged. Results report `performance.decoderHandovers`
  (desktop) and `decoderHandovers` (mobile export report).
- `decideRetry` answers a repeated browser decoder or encoder stall (`GPU_TIMEOUT` in `decode` or
  `encode`) at one frame with a smaller profile on the same renderer instead of treating it as a
  GPU hang. The editor probes encoders at the even size an odd-sized export is written at.
- Compose: a sequence transition named by kind (`"transition": "wipe-left"`) takes the theme
  transition's duration and easing only, not its parameters or version; an enum effect parameter
  is written by name only, and an index is refused with the choices; a box child's item fields
  that name content or structure (`children`, `text`, `shape`, `image`, `position`, `inset`,
  `type`) are refused at the item; mask outlines in the compose schema refuse unknown keys.
- `insertPointKey` refuses (`OffThePath`) a cut where a part of the timing curve runs past the cut
  value on either side, or past a segment end without a tangent on a curved segment; overshoot
  past an end with a tangent stays accepted and exact. `sampleCurve` velocity and
  `sampleTimeCurve` speed at a `points` table corner on a tick are the slope the curve arrives
  with.
- Frame rates measured from millisecond packet timestamps match NTSC and whole rates at 48 fps and
  above: the measurement spans at least 4 s and rates match within a relative 2.6e-4.
- `Exporter::for_project` exports the whole project from time 0, as the CLI and mobile do. A
  media node read before composition time zero holds its first frame (its `start`), also for
  composition sources.
- Split keeps the visual keys a motion-blurred clip's shutter samples past a cut, and lint no
  longer reports such keys, or keys of a motion-blurred `transform` node, as unreached.
- Measured text ink covers every box drawn (offsets, minimum sizes, span boxes, the highlight,
  bleeding boxes), and the hanging space of a right-to-left line sits at its left end.
- Subnormal float effect parameters and a subnormal transition progress act as 0 on every
  renderer.
- Windows: private directories accept read grants to any group and write grants only to the user,
  `SYSTEM` and `Administrators` (owner the user, or `Administrators` when the token is elevated);
  missing parents are created private.
- macOS: a native plugin that library validation refuses names the entitlement set to sign the
  host with; `scripts/sign-macos-host.sh` says whether fetched native plugins can load.
- Diagnostics: plugin manifest refusals are placed at the refused value; the text form writes
  characters outside printable ASCII (control characters, bidi overrides, non-ASCII text) as
  `\uXXXX` (the JSON report is unchanged).
- `@alpha2-sh/editor` peer dependency on React is `^19.3.0`.
- Releases skip running `ci` and `observe` only when a run of each, at a commit with the tag's
  tree and not from a pull request, ran and passed every job. `checksums.sha256` lists every
  asset except `commit.txt` and itself, including the
  `Alpha2FFI-<version>[-plugins].xcframework.zip.checksum` files.
- Testing: tests that need a hardware GPU, hardware video decode, sample media, half-float
  blending or a GPU-resident output path report a missing capability through the test contract
  (under `ALPHA2_REQUIRE` naming it they fail, and every skip is logged to `ALPHA2_SKIP_LOG`); the
  browser test pages count only the VideoFrame upload and its queue flush as a browser import
  loss; `npm run test:editor:package` fails when the consumer installs more than one
  `mediabunny`; child-process test parents fail when their child test did not run.
  `scripts/preflight.sh` checks `bundle-test` (in `full`) and `crates-package` (in `quick` and
  `full`). New fuzz targets `container_layout` (codec description and speaker layout parsers) and
  `parameter_sets` (H.264 and HEVC parameter sets and decoder configs, VP9 frame headers);
  `scripts/fuzz.sh` refuses a name that is not a target of `fuzz/Cargo.toml` and runs a target
  without a seed recipe from the shared seeds.

### Fixed

- Browser WebGPU no longer draws hardware-decoded SDR video brighter than the engine's own
  conversion of the same planes (Chrome on macOS converted the BT.709 transfer to sRGB in its
  `VideoFrame` copy): every presented frame is drawn on the reused 2D canvas and the canvas is
  copied, as WebGL2 already did.
- Editor: adjustment sources count as media the engine draws, so a project with an adjustment
  clip conforms and sends no host asset for it.
- An export's `hardwareFallbackReasons` names `alphaChannel` only for a source a hardware
  decoder would otherwise decode; a lossless alpha source with no hardware decoder (QuickTime
  RLE, PNG, raw RGBA, FFV1, GIF, WebP) is counted as `noHardwareConfig`.
- Audio: HE-AAC (SBR) tracks in MP4 and Matroska report the output rate and their frame timing at
  the core rate; AAC channel configurations 11-14 set the channel count; FLAC 5.0 and 5.1 without
  a mask name side speakers, as FFmpeg does; an AC-3 core followed by its E-AC-3 dependent frame
  adds the dependent speakers; mono HE-AAC v2 (parametric stereo) decodes as a stereo pair on
  Apple, Android and in the browser instead of failing.
- Audio: a program shorter than one 400 ms gating block has a loudness; held audio blocks leave
  host taps silent; a zero-length delay line no longer panics on a short output; encoded audio
  outputs keep their speaker layout (3.0 stays 3.0), and an encoder that does not take a layout is
  refused with a message naming codec and speakers.
- Audio: one continuation rule on the desktop and platform decoders: a chunk within its own length
  (or 2 ms, or two time-base units) of the expected position continues without a gap or overlap.
  Clean audio timestamp gaps no longer use up the concealment budget; only concealed damage past
  the record bound fails decoding. `Decoder::flush` continues after the last block or frame
  returned on every implementor (desktop audio and video, platform audio, stills).
- A source whose default audio track uses a decoder sources may not use plays its best allowed
  audio track instead of no audio.
- Containers: MP4 and MOV sound tracks in IMA ADPCM, G.711, G.722, G.728 and other fixed-size
  ADPCM codecs report their bits per coded sample (4 for `ima4`), as FFmpeg does; Matroska video
  with StereoMode 6, 7, 8, 9, 12, 13 or 14 reports the display size FFmpeg does; FLAC seek table
  points are used only when a frame with that first sample is at the offset; an extensible WAV
  whose samples are stored wider than their valid bits (24 in 32) reports its full duration; an
  HEVC `hvcC` record with configuration version 0 is read as a record on mobile and in the
  browser, as FFmpeg reads it.
- MP4: samples an edit list leaves out (each edit's pre-roll, frames between edits) are decoded
  but no longer shown, also where they share a time with a shown frame, and a seek near the end of
  one edit starts at that edit's keyframe. Copying an AAC track with iTunSMPB priming into MP4
  keeps the priming (an edit list, as FFmpeg's stream copy writes), so the copy no longer plays
  about 44 ms of priming at its start.
- Source-frame extraction and processor runs (`extract`, `processPlugin` on the host; `extract`
  and `process` on mobile; `runExtractor` and `runProcessor` in the browser) read a video source's
  frames with its declared `color_metadata`, as renders do, instead of the frame tags. On macOS,
  VideoToolbox-decoded frames of a source that declares its color keep the declared range instead
  of the pixel buffer's, so exports and stills of such a source match software decode.
- `alpha2-host serve` answers every frame exactly once: an unreadable or oversized frame on a host
  without a GPU is refused with a startup report instead of starting a device, and an
  `extract.ack` with attachments fails its extraction once. `cancel` and `status` requests check
  `protocolVersion` before their other fields.
- Host: a request waiting for a runtime effect or resource another request holds ends with
  `CANCELLED` when it is canceled or the host retires; a canceled export or processor output
  answers `CANCELLED` even when its partial file cannot be removed; making the GPU device is
  bounded by the request stall limit, and a hang ends the host with a fatal frame.
- Host: audio-only exports report the failure's details (stage, retry hint), and video exports
  report samples progress while stems are written. A still request that fails or is canceled
  part way names the stills already written; a still with `videoDecode: "hardware-required"`
  refuses a software-decoded frame as an export does.
- Media and plugin redirects and relative URLs resolve by RFC 3986 (a colon in a query no longer
  makes a reference absolute). A remote media server that answers a shorter range than asked
  (`206`) is read to the end, asking again for the rest, instead of failing as changed media.
- Native export: an export whose audio encoder thread panics or stops before finishing fails
  instead of publishing a file missing its last audio; provider-only decode shards no longer open
  decoder sessions past the planned session count. On Windows, a caller waiting behind a D3D12
  video test encode that timed out gets the timeout at once instead of starting a second test
  encode on the hung device. Android and browser H.264 exports of very wide or tall frames pick a
  level whose frame side limit holds them.
- macOS: VideoToolbox user-data SEI is stripped at the shared encoder receive, so every
  VideoToolbox export (with audio, mattes) is byte-repeatable.
- Mobile preview: a play range whose start lay past a shortened timeline no longer panics the
  preview thread; frames are numbered by exact frame starts (no drift at 90 or 144 fps); emptying
  the timeline while playing ends at 0; playing without a window advances the position, audio and
  `Ended`; an update that supplies a missing audio asset starts the sound, and one that removes
  every sound plays on by the wall clock; a lost GPU device is replaced on the next frame.
- Mobile: `frames()` refuses a source drawn by a provider (`FramesFrom.Source`) at the call. On
  Android a decoder buffer the GPU refuses is copied through memory (the stream decodes into
  memory from then on) and counted in `surfaceFallbacks` instead of failing the export or frame,
  and GPU faults during an import fail with their error code.
- Rendering: a NaN in a linear half-float frame no longer panics the CPU renderer's composite (a
  trap in the browser CPU backend); linear half-float frames from providers, the browser frame
  supply or decoders draw NaN halves as 0 and infinite halves as the largest finite half of their
  sign, the same on the GPU and the CPU; a GPU-uploaded alpha plane shorter than the visible rect
  is refused, as the CPU path refuses it.
- Effects: the `heart`, `horizontal-open` and `vertical-open` transitions draw finite pixels at
  very small progress, and `halftone` draws defined dots over linear sources outside 0 to 1;
  `displacement-map` on the CPU renderer no longer reads past the last column or row of an
  odd-sized picture; on the CPU renderer a nearly opaque layer blended in linear light matches the
  GPU (the encoded-space shortcut starts at `1 - 2^-12`).
- 3D LUTs (`.cube` files and registered tables) with an RGB sample past the half-float range
  (65504) or a domain span that overflows or is subnormal are refused, naming the line for a
  `.cube` file. Color fonts (COLR) no longer panic on a near-singular paint transform or a
  gradient position past float range; a fill whose transform cannot be inverted within Skia's
  tolerance is skipped.
- `motionPath` refuses a position whose values or tangents are not finite instead of answering
  `null` coordinates. The nearest point of a path skips subpaths without vertices instead of
  answering the canvas origin. A still shutter window that does not contain the frame time places
  the layer at the window's value.
- A pinned GL adapter refused for its version names the adapter and the reason instead of
  reporting that the pin names no adapter. `createForCanvas` and `createForHtmlCanvas` fall back
  to WebGL2 when a WebGPU device fails to open; a refusal after both names both failures, and
  `renderer: "auto"` reports that message.
- Text: a layout text whose runs change weight, size or style no longer shares a cached shaping
  with its plain twin; a highlighted text measures and fits once a run has started; browser text
  breaks lines where the portable host does.
- Lottie: several masks on one layer, mask opacity and mask expansion are reported as unsupported
  features (`UnsupportedFeature`) in the probe report.
- Edits: a ripple edit no longer clamps bus pans and audio effect parameters (negative decibels,
  EQ frequencies) of a shifted owner into the gain range; each value keeps its own range.
  `remove_ranges` with `ripple: none`: a clip that is not a target but shares a crossed transition
  with one loses only its overlap and keeps its other transitions (which before were dropped and
  failed validation), no longer makes the request fail on its fades, and no longer has parts in
  `created`.
- `alpha2/edit`: `split` retargets the readers of the right part and keeps transitions on the part
  that covers them, and a reversed clip's split matches the forward rule in the engine;
  `slideLimits` gives the room a slow neighbor allows, and extreme stretched composition scales
  keep the nearest representable scale; ripples move send gains, bus gains and pans and effect
  parameters as the engine does, and a start-edge ripple trim moves its own track from where time
  closes.
- Compose: a picture placed in a box is checked on every frame its layout changes (it was checked
  at the box's first and last tick only), and a box whose layout changes beside a picture over
  more than 3600 frames is refused; `inset` and `motion_blur` on a text, shape or color inside a
  box are refused (they were dropped); a sequence child of any kind shorter than the transition
  out of it is refused at its own path (before, only a single picture was checked).
- Compose: a list parameter's default gets its items' defaults, as the same list given as data
  does; a cue or word speaker name and a stroke dash pattern the model refuses are refused at the
  field; animated enum and bool effect and generator parameters compile (their keyframes hold); a
  repeated key in a spec, template, facts or data is refused at the key (the last one was taken),
  so the engine and diagnostics agree; a group child, group adjustment or box leaf that ends
  before its parent keeps its fade-out and exit, and one that starts late keeps a curve crossing
  its start; the template lint reports a name inside an aliased `$each` node once.
- Diagnostics: a built-in effect or generator use and a compose node holding only placement
  fields get the walker's findings (misspelled or mistyped parameters, missing fields); the certain
  fix for an integer written with a fraction (`123456789012345678.0`) keeps every digit; a
  project or plugin manifest under the byte cap whose text is non-ASCII is no longer reported as
  too large; `diagnose` gives each document kind only the options it reads.
- Validation: `validateProject` reports the text fit, clamp and height bounds the engine refuses,
  and the padding shorthand takes only the numbers its pattern allows; `schemaProblem` judges
  lengths, own keys and object equality as JSON Schema does; lint checks caption tracks built from
  words with the cues they build.
- Browser: an audio decoder failure after the track decoded audio is reported as the failure
  itself (for example `ALLOCATION_FAILED` for a reclaimed codec), not as undecodable input; frame
  mixing times a frame and the one after it at the nearest tick, as the decoders and native hosts
  do; decode concurrency limits hold when a request arrives just as a slot is released; the
  capability report names the adapter the browser gives. A frame imported with
  `uploadDegradedVideoFrame` stays refused for export until that frame is replaced, whatever else
  of its source is uploaded, and a clean re-upload of it clears it.
- `@alpha2-sh/node`: module-level calls honor the plugin and remote media options.
- Editor: a timeline whose only content is captions from words draws in the preview, and a caption
  track without a `cues` key no longer fails in the preview worker; the program end (playback
  stop, default export range) counts the timeline words a caption track builds its cues from;
  caption cues whose text is runs are kept; the editor keeps each surviving caption cue's instance
  id after an engine edit removes a cue, instead of shifting ids by position.
- Editor: disposing a preview binding while the preview recovers from a lost GPU leaves it
  unbound, the next seek no longer rebuilds the renderer, and a failing recovery no longer reports
  `preview_unavailable`.
- Editor: canceling an export after it finished, or a failure while publishing it, also releases
  its stem files; native export retries record the encoder they sent and no longer say they switch
  to a software video encoder; proxy exports and previews of an online source find its kept
  proxies.
- Editor: a font import that is canceled or fails after its face was registered leaves no face
  in `document.fonts`; canceling a URL import whose range reads stall rejects at once, and an
  import rejects as soon as one of its files fails, disposing the files still staging when they
  finish.
- Editor: adding, resizing or removing a transition moves a time-curved clip's curve with the
  clip; a timeline ripple through an engine edit moves markers with the time, and an edit that
  changes nothing adds no undo step; hiding a track keeps the clips a binding reads through
  (muted, undrawn); a graph preset on a clip sharing its composition detaches it first; relink
  keeps the asset's name and the project source's own fields (a declared `color_metadata`,
  `made_by`), taking the probed color only where the source records none.
- Editor: a locked track can take sync lock changes; `asset.put` refuses mismatched ids; unknown
  commands are refused; effect stacks with a cycle are refused.
- `alpha2.silence`: thresholds of 0.15 and below find silences again (speech ends below
  `max(threshold - 0.15, 0.01)`).
- Releases: a re-run of the release workflow after a failed upload resumes the draft release and
  publishes it; crates, npm and PyPI are published only after the GitHub release is public and
  holds every asset; every crate is packaged and verified before the GitHub release is created;
  `compliance/SOURCE.md` in native archives takes the FFmpeg version, source URL and source
  SHA-256 from the FFmpeg lock file; CI known-failure entries no longer count as expired while
  the workspace is at a prerelease of their release.
- The object callouts recipe shows the forward and backward passes it describes and says empty
  frames take the nearest detection in time.

## [0.11.1] - 2026-12-13

### Fixed

- Browser extraction of mono source audio from a multichannel source with no declared speaker layout
  (plain PCM WAV, float WAV, Matroska PCM) failed with `"mono audio needs the source's speakers"`;
  it now applies `FFmpeg`'s default layout for the channel count, matching the native host. Affects
  `alpha2.beats`, `alpha2.silence`, and `alpha2.transcribe` in the browser and the editor.

## [0.11.0] - 2026-12-12

### Breaking

- `alpha2-host serve` `PluginPolicy::DEFAULT` changed from `origins: ManifestOnly, root: Any` to
  fail-closed `origins: None, root: None`: explicit `--plugin-root` and `--plugin-origins` flags
  are required to load local or remote plugins, `--plugin-origins manifest` is an explicit opt-in
  for same-origin remote manifests, and local hash/length mismatch errors no longer disclose the
  local file's actual SHA-256 digest or byte length.
- Replaced `alpha2-host-core` with four acyclic crates: `alpha2-host-media`, `alpha2-host-plugins`,
  `alpha2-host-protocol`, and `alpha2-host-pipeline`.
- Gated `alpha2-gpu::validation_log` behind the opt-in `validation-log` feature (enabled only in
  workspace dev-dependencies); default builds enforce `forbid(unsafe_code)`.
- Mobile bindings (`alpha2-mobile`): `ExportRequest.include_audio` now defaults to `true`; all five
  request records (`ExportRequest`, `StillsRequest`, `PlayerRequest`, `FramesRequest`,
  `ExtractRequest`) separate `effect_assets` from `assets`; all non-standard mobile error codes
  (`UNSUPPORTED`, `ENCODERS_REFUSED`, `DECODE_FAILED`, `OUTPUT_IO_FAILED`, `ENCODE_FAILED`,
  `RENDER_FAILED`, `SOURCE_FAILED`, `AUDIO_RENDER_FAILED`, `ABORTED`) are unified onto canonical
  `PROTOCOL_CODES`.
- Merged `WebCpuRenderer` into `WebEffectRegistry` in `alpha2-wasm` (internal JS glue; the public
  `alpha2` TypeScript API is unchanged).
- Root `Cargo.toml` defines `default-members` covering the 46 SDK-free crates so default `cargo`
  commands run without FFmpeg or Vulkan SDKs; full native builds use `--workspace`.

### Security

- `MediaTransport` validates permanent redirects (`301`/`308`) before caching and re-validates on
  every cached lookup (including hop 0 and redirect cycle caps).
- Plugin HTTPS fetches enforce `AddressRule` SSRF filtering (including RFC 6890/8215 NAT64
  `64:ff9b::/96`, `64:ff9b:1::/48`, and discard `100::/64` blocks) with 30 s resolve, connect,
  response-head, and per-read timeouts behind `--plugin-private-addresses` (default `refuse`),
  fail-closed `PluginPolicy::DEFAULT`, and uniform hash/size mismatch errors without local digest
  or byte-length disclosure across `alpha2-host`, `alpha2-host-plugins`, and `alpha2-mobile`.
- Canonical `--plugin-root` and manifest directory confinement closes inside-root and outside-root
  symlink escapes in both `alpha2-host` and `alpha2-mobile`; relative manifest references
  containing `?` or `#` are rejected.
- Hardened `alpha2_os::create_private_directory` on Unix (`symlink_metadata`, mode `0700` without
  group/other bits, sticky-or-non-world-writable ancestor checks) and Windows (protected DACL for
  current user, `SYSTEM`, and `Administrators`, reparse-point refusal, owner and `Everyone`/`Users`
  write ACE checks), and pinned macOS ad-hoc signed native plugin copies with `--identifier` and an
  atomic `.signed-sha256` sidecar verified before loading.
- Replaced RFC 9110 `http_date()` parsing with an O(1) exact-calendar parser using checked
  arithmetic, and added a panic guard around `RemoteReader::run_job`.
- Switched WASM `emit` and `resource_size` hostcalls to zero-copy reads, added pre-copy length caps
  on `resource_read` and `describe`, unlocked Cranelift JIT compilation, made native plugin
  callbacks thread-safe (`Mutex<State>` and `Forward: Send`) with address-stable resource buffers,
  and guaranteed `ProcessTransport` child process reaping.
- Added `catch_unwind` across all four `extern "C-unwind"` callbacks in `alpha2-apple-media`, RAII
  `PixelBufferLock`, and checked plane and extended-pixel bounds.
- Hardened raw MP4 audio speaker-layout parsing (`mp4_moov_speakers` in `alpha2-container`) with
  bounds-checked box bodies, a nesting depth budget (8), lazy box iteration, and no `stsd`
  recursion inside sample entries.

### Added

- A `media` node of a composition takes a `time_map` in place of its `start`: `{ "keyframes",
  "before", "after" }` of `{ time, source_time, interpolation }`, as a clip's `curve` time map,
  mapping composition time to the time of its source (a file, an image, a generated source or
  another composition). One keyframe holds the source at that time; a source time before zero
  holds the first frame. Data read through the node (`via: { "node" }`), text and layout
  generators and the node's frame needs follow the map. A map that cannot be played is
  `model.invalid_node_time_map`. Hosts and engines of 0.10.0 refuse documents that use it.
- A composition value may read data through the composition's `clip` node (`via: { "node":
  "clip" }`): it then follows the source time of the timeline clip showing the composition, under
  that clip's time map, through `group` nodes too. Every clip showing the composition must show
  the data set's source. Hosts and engines of 0.10.0 refuse documents that use it.
- A point binding takes `measure: "extent"`: the point is read as a width and height (its space's
  scale without the offset of the space's origin), for a size or scale that follows a measured
  box. Points only, without `offset`. Hosts and engines of 0.10.0 refuse documents that use it.
- A mask's path (a clip's `masks`, a `shape_mask` node's) takes a `data` form, `{ "mode": "data",
  "data", "channels", "closed", "via", "space" }`: 3 to 64 distinct channels of a `points` set,
  one vertex each, joined by straight segments. Each vertex follows its channel as a bound
  position does. Hosts and engines of 0.10.0 refuse documents that use it.
- `bake` follows a composition value read through a time-mapped `media` node (keys where the
  shown source time passes a sample, and at the breaks of the curve for linear data) and through
  the `clip` node (the keys of the one clip showing the composition), and writes a data-bound
  path as path keyframes. It refuses a value read through the `clip` node as `no_single_reader`
  when no clip or several clips, a group or a composition source show the composition.
  `shape_mask` node masks are bake targets as a clip's masks are.
- A source extraction input takes `frame_rate` on a source video: the extractor gets the frame
  shown at each time of that grid across the range (a frame repeated or skipped as the grid
  asks), and its context reports the grid rate. The desktop reader decodes on through a short gap
  instead of seeking for each grid time. Hosts of 0.10.0 refuse the request.
- `alpha2_eval::sample_path_at`, the path of a path geometry at a time with its data context.
- The built-in catalog (`schema/effects.v1.json`, `builtinCatalog()`, the `capabilities` effect
  catalog) gives each effect, transition and generator a `description` of what it draws and each
  parameter a `description` of what it does, with which way a direction, angle or center points.
  The schema reference shows them.
- Five built-in effects and one built-in generator, each with a GPU shader and a CPU kernel:
  `alpha2.effect.shadows-highlights` (brightens or darkens the dark and bright tones separately,
  `shadows`, `highlights`, `tonal_width`, keeping hue), `alpha2.effect.glint` (star-shaped streaks
  across the bright parts: `threshold`, `knee`, `arms`, `length`, `angle`, `intensity`, `color`),
  `alpha2.effect.lens-flare` (a streak and up to eight ghosts screened over the picture),
  `alpha2.effect.light-sweep` (a band of light added inside the picture's alpha, brighter on its
  edges), `alpha2.effect.fracture` (the picture broken into irregular shards that move, shade and
  outline on their own; key `displacement` to shatter) and `alpha2.generator.radial-lines` (speed
  lines converging on a point, with count, density, thickness, length jitter and an `evolution`
  that redraws the set each turn). Hosts and engines of 0.10.0 refuse documents that use them.
- Optional parameters on five built-in effects, whose defaults draw as before: `alpha2.effect.glow`
  takes `knee` (a soft threshold) and `color` (a tint for the glow); `alpha2.effect.vignette`
  takes `center`, `roundness` (0 follows the frame's aspect, 1 is a circle) and `color` (the
  color the edges fade toward); `alpha2.effect.film-grain` takes `colored` (grain per channel)
  and `response` (grain strongest in the mid-tones); `alpha2.effect.halftone` takes `ink` and
  `paper` colors for `mono` mode; `alpha2.effect.wave-warp` takes `wave` (`sine`, `square`,
  `triangle`, `sawtooth` or `noise`). Hosts and engines of 0.10.0 refuse documents that set them.
- A text Range selector takes `easing` (any easing curve, applied to each unit's shaped selection
  before `amount`), `order` (`forward`, `reverse`, `from_center`, `from_edges`, `random`) and
  `seed` (the random order's permutation). An easing that leaves [0, 1] carries offset, scale,
  rotation and tracking past their values while opacity, colors and reveal stop at theirs. Hosts
  and engines of 0.10.0 refuse documents that use them.
- Text animators take three more selectors: `nth` (every `step`th unit from `offset`, as CSS
  `:nth-child`), `wave` (a sine, triangle, square or sawtooth selection over the unit index between
  `min` and `max` in [-1, 1], with an animated `phase`) and `wiggly` (After Effects' Wiggly: each
  unit's selection wanders between `min_amount` and `max_amount` at `wiggles_per_second`, at most
  100, with `correlation`, temporal and spatial phases and a `seed`). A negative selection moves,
  turns and tracks the other way and shrinks a scale; opacity, colors and reveal take it as 0.
  Text generators, captions and layout texts take them. Hosts and engines of 0.10.0 refuse
  documents that use them.
- Text animators take `stroke_width`, After Effects' Stroke Width: how far a selected character's
  strokes reach together, in font sizes up to 0.5, each stroke scaled in proportion; 0 removes
  them. Hosts and engines of 0.10.0 refuse documents that use it.
- Text style values take keyframes: a text's or a caption's `fill`, a stroke's `color` and
  `width`, a shadow's `color`, `offset` and `blur`, a text box's `color`, `padding`, `radius`,
  `offset` and border `width` and `color`, a layout box's `fill`, `strokes` and `shadows`, a
  text run's `fill`, `strokes`, `shadows` and `background` (in layout texts too) and caption style
  patches. Each is written bare as before, or as `{ "mode": "keyframes", ... }` (or `constant`) on
  the text's own clock; a constant is written back bare. Values that leave their range by
  extrapolation are clamped. Hosts and engines of 0.10.0 refuse documents that use the tagged
  form.
- A text box (`background.color`) and the highlight (`highlight.color`) take a gradient, its
  positions in each box's unit square. `background.offset` moves a text's boxes without its glyphs,
  and `background.min_size` gives them a smallest size that they grow to about their center. Hosts
  and engines of 0.10.0 refuse documents that use them.
- A text run's style takes `shadows`, cast in place of the text's, lengths relative to the run's
  size (CSS `text-shadow` on an inline box), and `background`, a padded, rounded, bordered box
  behind the run alone (`extent` `line`; not with `background_color`). A text's runs set at most 4
  distinct shadow lists. Both are paint-only: line breaks, placement and the layout report do not
  change. Hosts and engines of 0.10.0 refuse documents that use them.
- `background.bleed` (`left`, `right`, `top`, `bottom`) runs those edges of a text's boxes on to
  the edge of its frame (the canvas for captions, the generator's picture for text generators):
  with a gradient paint, a shade behind captions. Not with `extent` `revealed` nor on a run box.
  Hosts and engines of 0.10.0 refuse documents that use it.
- `background.follow: "units"` moves a text's boxes with its animated characters: each line's box
  is cut where their motion differs and each piece moves, fades and reveals with them. `extent`
  `line`, or `block` with `animator_grouping` `all`; not with `revealed` or `bleed` nor on a run
  box. Hosts and engines of 0.10.0 refuse documents that use it.
- Text styles, run styles, layout boxes and caption styles take `font_synthesis_weight` (`none` by
  default, `auto`), CSS `font-synthesis-weight`: with `auto`, a weight of 600 or more on a face
  that cannot reach 600 draws emboldened outlines (1/48 em each side) with the same advances.
  Hosts and engines of 0.10.0 refuse documents that use it.
- Caption tracks take `speaker_label`: the cue's speaker drawn before its text (`inline`) or on a
  line above it (`line`), from a `{speaker}` template (default `"{speaker}: "`), in a run style, on
  every cue or only when the speaker changes. Text animators and timing selectors skip it. Hosts
  and engines of 0.10.0 refuse documents that use it.
- Layout boxes take `blend_mode`, CSS `mix-blend-mode` with the clip blend modes: the box blends
  with what is drawn before it in its nearest group. Hosts and engines of 0.10.0 refuse documents
  that use it.
- Layout boxes take `clip_path` (`shape`, `fill_rule`), CSS `clip-path` with a shape in the box's
  padding box: it clips the whole box and moves with its transform. Hosts and engines of 0.10.0
  refuse documents that use it.
- Layout boxes take `image` (`input`, `fit`, `position`): a picture of one of the generator node's
  inputs, drawn as CSS draws a replaced element, sized by `object-fit` and placed by
  `object-position`, cut to the content box and drawn under the box's group fields. Generator
  nodes take `inputs` (name to node id, at most 8), the pictures their layout's image boxes show.
  Hosts and engines of 0.10.0 refuse documents that use them.
- Compose: a text `reveal` takes `easing` (a name, a CSS function, a spring or an easing object;
  each unit's appearance follows it), `order` (`forward`, `reverse`, `from_center`, `from_edges`,
  `random`) with `seed`, and `by: "character"` (characters other than white space). A spring
  without `duration` lasts until it settles; steps that rise at the end or at both ends are
  refused. Engines of 0.10.0 refuse specs that use them.
- Compose: a `layout` node takes `inputs`, compose nodes its image boxes show by name (at most 8).
  A bare still image is shown at its own size; any other input as a group draws its children.
  Engines of 0.10.0 refuse specs that use it.
- Builders: `image(input, { object_fit, object_position })` in `alpha2/layout` and
  `alpha2.layout`; layout text props take `font_synthesis_weight` and a keyframed `fill`; caption
  tracks take a speaker label (`captionTrack({ speakerLabel })`,
  `caption_track(speaker_label=...)`).
- `alpha2/text`: the wasm text rasterizer takes `synthesizeBold` on the request and its runs and
  `strokeWidth` in a cluster state; a box `color` takes a gradient and `background` takes
  `offset`, `minSize`, `bleed` and `follow`; runs take `background` and `caster`. The result gives
  one plane per caster (`casterCount`, `takeCaster`), so a page can cast each run list's shadows,
  and the bleeding boxes in `bleed` for the page to draw.
- `alpha2_render::RenderGraph::add_bounded` and `RenderNodeKind::Bounded`: a node's result kept
  inside a pixel rectangle, stored at the rectangle's size on the GPU when only composites read it;
  `gaussian_reach_pixels`.
- [`docs/recipes/`](docs/recipes/README.md): looks built from built-in effects, composition nodes,
  masks, keyframes, and first-party plugins (color grades, skin smoothing inside face ellipses,
  lighting, overlays, wipes, flashes, split screens, LUT color maps, stylized looks, band offsets,
  glows, push and slide transitions, mosaics, a retimed split screen, text staggers and waves,
  caption shades, speaker labels, portrait background blur/replacement, dynamic object callouts,
  and denoised dialogue), each with a whole project in `tests/cases/recipes/` and the engine
  release it needs.
- Additive `alpha2-plugin/1` extensions (leaving `PluginV1`, `HostV1`, `alpha2_plugin_v1`, and
  `alpha2_abi() -> 1` unchanged): `kind: "processor"` plugins with `audio` (`f32`) and
  `video_matte` (`luma8`) outputs, emit record tags `4` (`audio_block`) and `5` (`mask_frame`),
  declarative `lazy` + `when` pinned resources resolved against effective `params` before `begin`
  (with `plugin.prefetch(params)` in `alpha2/plugins`), optional `descriptor.recommended_backend`
  (`cpu` or `gpu`), optional `begin` context `gpu` hints (`allowed`, `preference`, `adapter_class`,
  `backend`), and `alpha2-plugin-sdk` `Processor` / `export_processor!`. Loaders of 0.10.x refuse
  manifests using new manifest or descriptor fields with `PLUGIN_LOAD_FAILED`.
- Host plugin GPU policy, warm worker pool, and SDK GPU helpers (`alpha2-host`,
  `alpha2-host-plugins`, `alpha2-gpu`, `alpha2-plugin-sdk`):
  - `alpha2-host serve` adds `--plugin-gpu` (`auto`, `off`, `force`) and `--plugin-warm-workers`
    (`on`, `off`; automatically `off` under `--max-requests 1`), exposed in `@alpha2-sh/node` and
    Python client `plugins` options (`gpu`, `warmWorkers`/`warm_workers`).
  - `capabilities.plugins.gpu` reports `{ allowed, adapterClass, backend }`; `allowed` is `true`
    only when native plugins are admitted (`--plugins native`) and `--plugin-gpu` is not `off`.
    Plugin GPU probing is lazy so `--renderer cpu` (with `--plugin-gpu off` or non-native plugin
    modes), `--plugins off`, `--plugins wasm`, and wasm plugin runs open no graphics driver.
  - Under `--plugin-isolation process` and `--plugin-warm-workers on`, a bounded `WorkerPool`
    reuses idle native workers across runs, resetting per-run plugin and shared-memory state within
    a 2 s shutdown grace and disposing workers immediately on trap, limit, cancel, wire error,
    invalid emit, or reset timeout.
  - `alpha2-plugin-sdk` adds `GpuWorkload` (`CpuPreferred`, `CompactVision`, `Heavy`),
    `DeviceChoice::resolve` (combining optional `params.device` `auto`/`cpu`/`gpu` with
    `context.gpu`), and a shared GPU-to-CPU fallback holder that rebuilds on CPU with a `WARN`
    host log on GPU runtime, model preparation, or first-inference error under `device: "auto"`
    (driver traps are not recoverable and end the run with `PLUGIN_TRAPPED`). First-party neural
    plugins upgrade `tract-onnx`/`tract-tflite` to `0.23.11` and enable opt-in native `tract-wgpu`
    `0.23.11` in `alpha2.matte`, `alpha2.faces`, and `alpha2.object` (`mode: "detect"`).
- Mobile native plugin runtime (`alpha2-mobile`, `plugins/mobile-bundle`, `alpha2-host-plugins`,
  `alpha2-plugin-sdk`, `alpha2-plugin-pack`): `Plugin.loadBundled` loads bundled Android `cdylib`
  artifacts (16 KB ELF page aligned) from `nativeLibraryDir` and statically linked iOS `staticlib`
  plugins via `plugin_table()` and `StaticPluginRegistry`, falling back to `wasm32`, while
  `Plugin.selectedArtifact()` reports the chosen `target` and `kind` (`staticlib`, `cdylib`, or
  `wasm`). The iOS `--plugins` XCFramework links and automatically registers the eight pure-Rust
  first-party plugins (`alpha2.beats`, `alpha2.scenes`, `alpha2.silence`, `alpha2.track`,
  `alpha2.denoise`, `alpha2.object`, `alpha2.matte`, `alpha2.faces`) on CPU (`alpha2.transcribe` is
  not bundled on iOS). `ProcessRequest`, `ProcessHandle`, `ProcessProgress`,
  `ProcessProgressEvent`, and `processPlugin` are gated behind the `plugins` feature (`--plugins`
  builds), and mobile native GPU probing runs lazily on the first run that may use a GPU.
- Derived-media processing (`processPlugin` in `alpha2-host`, `@alpha2-sh/node`, Python
  `HostClient.process_plugin`, `Alpha2.processPlugin` in `alpha2-mobile`, and `alpha2/process` in
  the browser) and `MediaSource.made_by` (`SourceMadeBy`) provenance:
  - Streams processor `audio_block` emits to 32-bit IEEE float WAV starting at the request range
    start (padding leading and forward gaps with silence) and `mask_frame` emits to full-range
    (`AVCOL_RANGE_JPEG`, BT.709) grayscale MP4 positioned relative to the request range start.
  - `processPlugin` follows `export` output rules: `overwrite` defaults to `false` (existing
    destinations fail with `IO_ERROR` unless `overwrite: true`), outputs matching any request input
    or `plugin.supplied` path fail with `INVALID_REQUEST`, and multiple outputs seal and hash into
    partial files before publishing together in a two-pass rename.
  - `video_matte` results report `codec` (`vp9`, `h264`, or `av1`): the desktop host tries
    `libvpx-vp9`, then H.264, then AV1 (a VP9 matte MP4 written on desktop may not decode
    everywhere, such as as a source on iOS), mobile encodes `h264`, and the browser tries `h264`
    then `vp9`. `madeBy.plugin` uses snake_case keys (`manifest_sha256`, `artifact_sha256`,
    optional `supplied`) matching `MediaSource.made_by` (`MadeByPlugin`).
  - `ProcessSession` (shared with the browser via the `ProcessSession` binding in `alpha2/wasm`)
    enforces even non-zero `mask_frame` dimensions and in-range `audio_block` bounds
    (`INVALID_EMIT`), fails any requested `audio` or `video_matte` output with no emitted records
    (`EXTRACTOR_FAILED`), rejects record tags incompatible with the output kind immediately
    (`INVALID_EMIT`), enforces a 256 MiB per-call emitted record payload budget (`INVALID_EMIT`),
    and sizes worker frames to carry maximum-size legal records.
- Four new first-party `alpha2-plugin/1` plugins (bringing the catalog to nine): `alpha2.object`
  (`1.0.0`, unified neural detector `mode: "detect"` via lazy YOLOX-Nano with opt-in `tract-wgpu`
  and single-object tracker `mode: "track"` via lazy VitTrack on one shared 8-slot
  `objects`/`presence`/`appearances` contract), `alpha2.denoise` (`1.0.0`, unified 48 kHz audio
  noise reduction processor with lazy DeepFilterNet3 `quality: "high"` and zero-download embedded
  RNNoise `quality: "fast"`, where `vad_grace_ms: 0` disables the voice gate and positive values
  enable a -20 dB floor voice gate with that hold time), `alpha2.matte` (`1.0.0`, extensible
  foreground matte processor shipping `subject: "person"` via lazy MediaPipe Selfie Segmenter
  TFLite models with opt-in `tract-wgpu`), and `alpha2.faces` (`1.0.0`, face bounding boxes,
  5-point landmarks, 8-slot tracking where `max_faces` limits simultaneous emitted tracks after
  linking, and optional 36-point face outlines `oval0`-`oval7` via bundled YuNet and MediaPipe
  Face Mesh models with opt-in `tract-wgpu`).
- `@alpha2-sh/editor`: `dataValue` accepts optional `measure` (`DataMeasure`), and composition
  graph helpers (`inputKeys`, `inputOf`, `acceptsInput`, `withInput`, `withoutEffectInput`,
  `neededInputs`, `compositionReads`, `withoutNodes`, `groupNodes`, `ungroupNode`) support named
  `inputs.<name>` on `generator` nodes (no pass-through input when bypassed; only named inputs
  shown by layout image boxes are required).

### Changed

- A project holds up to 1024 data sets (was 256), a layout up to 64 boxes drawn as one group (was
  16) and 256 text boxes (was 64), and a text style up to 16 animators (was 8). Hosts and engines
  of 0.10.0 refuse documents past the old limits. `MAX_DATA_SETS`, `MAX_LAYOUT_ISOLATED`,
  `MAX_LAYOUT_TEXTS` and `MAX_TEXT_ANIMATORS` change value in Rust, TypeScript, Python and
  `schema/project-limits.v1.json`, which adds `MAX_GENERATOR_INPUTS`, `MAX_NTH_STEP`,
  `MAX_SPEAKER_LABEL_BYTES`, `MAX_TEXT_BOX_MIN_SIZE`, `MAX_TEXT_BOX_OFFSET`,
  `MAX_TEXT_RUN_SHADOW_LISTS` and `MAX_WIGGLES_PER_SECOND`. `alpha2_text::MAX_REVEAL_EDGES` is 16
  (was 8) and `alpha2_text::MAX_TEXT_SPANS` 1024 (was 512).
- Isolated layout boxes, vector batches and shadowed texts hold GPU textures the size of their
  bounds instead of the canvas: 64 isolated boxes at 3840x2160 need 4 canvases, not 67. GPU pixels
  of layouts may differ from 0.10.0 by a code or two; CPU pixels are unchanged.
- The project schema's text style values are `Styled_*` (`anyOf` the bare value and its
  `Keyframed` form; TypeScript `Styled<T> = T | Keyframed<T>`, a Python alias), and a path
  geometry's `path` refers to `AnimatedPath` (the keyframed forms and the data form) in place of
  `Keyframed_Path`; its TypeScript type is `AnimatedPath` in place of `Keyframed<Path>`.
- Diagnostics name a generic type's family (`Keyframed`, `Animated`, `Styled`) as their
  reference. A binding through a node that is neither a media nor a clip node reads "reads
  through a node that is not a media or clip node of its composition". The style errors of
  caption cues and text generator runs also cover the speaker label and
  `MAX_TEXT_RUN_SHADOW_LISTS`.
- Compose: an `image` field in a `box`'s css or a child's item fields is refused with a message
  naming the `layout` node.
- TypeScript: `BuiltinEffectCatalogEntry` and its parameters have `description: string`;
  `Canonical<T>` in `alpha2/project` narrows `Styled<Rgba>`, `Styled<Paint>`, `TextHighlight`, and
  `TextBackground` so hex strings and bare `Rgba` do not leak into canonical `Styled` types.
- First-party plugins: bumped patch versions of the five republished plugins (`alpha2.beats`
  `1.0.1`, `alpha2.scenes` `1.0.2`, `alpha2.silence` `1.2.1`, `alpha2.track` `1.0.1`,
  `alpha2.transcribe` `1.2.1`; republished packs carry `recommended_backend` and require engine
  `0.11.0` or later). `alpha2.transcribe` now honors `--plugin-gpu off` (`context.gpu.allowed ==
  false`) under `device: "auto"`.
- Rust: new public fields. `alpha2_model`: `MediaSource.made_by`, `NodeOp::Media.time_map`,
  `NodeOp::Generator.inputs`, `DataBinding.measure`, `PathGeometry.data`,
  `TextSelector::Range.easing`, `order` and `seed`, `TextAnimatorProperties.stroke_width`,
  `TextStyle`, `TextRunStyle`, `TextStylePatch`, `LayoutNode` and
  `LayoutTextStyle.font_synthesis_weight`, `TextRunStyle.shadows` and `background`,
  `TextBackground.offset`, `min_size`, `bleed` and `follow`, `Captions.speaker_label`,
  `TextRun.generated`, `LayoutNode.blend_mode`, `clip_path` and `image`.
  `alpha2_eval`: `CompositionPlan.media_time_maps`, `mapped` and `clip_nodes`,
  `StepOp::Media.time_map`, `StepOp::Generator.time_map` and `inputs`,
  `SampledSelector::Range.easing`, `order` and `seed`, `SampledAnimator.stroke_width`,
  `EvaluatedText.font_synthesis_weight`, `EvaluatedNode.blend_mode` and `clip_path`.
  `alpha2_text`: `TextRasterRequest.synthesize_bold`, `TextSpan.synthesize_bold`, `background`
  and `caster`, `TextBackground.gradient`, `offset`, `min_size`, `bleed` and `follow`,
  `TextRasterResult.casters` and `bleed`, `ClusterState.stroke_width`. `alpha2_layout`:
  `ClusterReport.generated`, `TextDraw.run_shadows`. `alpha2_engine`: `TextTexture.casters` and
  `bleed`. `alpha2_render`: `EffectDef.description` and `ParamSpec.description` (`None` for a
  runtime effect). `alpha2_compose`: `Reveal.easing`, `order` and `seed`, `Layout.inputs`. A Rust
  struct literal or exhaustive pattern of these types needs the new field.
- Rust: new public variants `ModelError::InvalidNodeTimeMap`,
  `BindingProblem::ClipShowsOtherSource`, `EditError::NoSingleReader`,
  `ShapeProblem::PathDataOutsideMask` and `PathRepeatsAChannel`,
  `LayoutProblem::{ImageWithOtherContent, ContainerFieldOnImage, UnknownImageInput,
  ImageWithoutInputs}`, `TextSelector::{Nth, Wave, Wiggly}` and
  `SampledSelector::{Nth, Wave, Wiggly}`, `NodeContent::Image`, `RevealUnit::Character` and
  `RenderNodeKind::Bounded`. New public types and constants: `SourceMadeBy`, `NodeTimeMap`,
  `NodeTimeMapProblem`, `DataMeasure`, `PathBinding`, `MappedSteps`, `Styled`, `RangeOrder`,
  `TextWaveform`, `FontSynthesis`, `SpeakerLabel`, `LabelPlacement`, `LabelWhen`, `TextBoxBleed`,
  `TextBoxFollow`, `LayoutClipPath`, `LayoutImage`, `ObjectFit`, `EvaluatedImage`, `ImagePicture`,
  `StrokeWidthMix`, `BoxFollow`, `TextCasters`, `TextCaster`, `TextBleed`, `MAX_PATH_CHANNELS`,
  `MAX_GENERATOR_INPUTS`, `MAX_NTH_STEP`, `MAX_WIGGLES_PER_SECOND`, `MAX_SPEAKER_LABEL_BYTES`,
  `MAX_TEXT_RUN_SHADOW_LISTS`, `MAX_TEXT_BOX_OFFSET`, `MAX_TEXT_BOX_MIN_SIZE`,
  `alpha2_text::MAX_TEXT_CASTER` and `alpha2_text::SYNTHETIC_BOLD_OFFSET`; functions
  `alpha2_eval::{sample_text_style, sample_styled_paint, sample_strokes, sample_shadows,
  sample_background}`, `alpha2_layout::run_shadows`, `LayoutPlan::with_images`,
  `GeneratorPlan::with_images`, `Generator::image_inputs`, `LayoutNode::for_each_image`,
  `TextRunStyle::has_keyed_values`, `TextStyle::has_keyed_values`, `TextStroke::new` and
  `TextShadow::new`.
- **Breaking (Rust):** the text style fields that take keyframes are `alpha2_model::Styled<T>`
  (`TextStyle.fill`, `TextRunStyle.fill`, `TextStylePatch.fill`, `LayoutNode.fill`,
  `TextStroke.color` and `width`, `TextShadow.color`, `offset` and `blur`, `TextBackground.color`
  (a `Styled<Paint>`), `padding` and `radius`, `TextBoxBorder.width` and `color`), so
  `TextStroke` and `TextShadow` are no longer `Copy`; `TextHighlight.color` is a `Paint`.
- The wasm modules grow with the new effects, text and layout features: the main module by about
  964 KB, the compose module by about 783 KB.
- Migrated browser `audio-layout.ts` parsing to Rust/WASM (`alpha2-container`) using the caller's
  loaded `alpha2/wasm` engine binding (avoiding a second WASM module instance in `probeAudioSource`
  and `probeAudioDecode`), exposed `remoteContentHash` (`remote_content_hash`) in `@alpha2-sh/node`
  and the Python client, added `plugin_manifest` diagnostics across Python, browser WASM, and
  mobile, and generated TypeScript `compose.v1` schema types (`compose-schema.ts`).
- Encapsulated `alpha2-ffmpeg-bridge` behind `alpha2-native` (removing the direct dependency from
  `alpha2-host`), decoupled `alpha2-apple-media` from `alpha2-engine` and `wgpu`, and pruned unused
  runtime dependencies across workspace crates.
- Decomposed large Rust (`compose`, `text`, `engine/audio`, `ffmpeg-bridge`, `host`) and TypeScript
  (`alpha2/project`, `alpha2/mediabunny`, `node`) modules into focused submodules; migrated core
  `@alpha2-sh/editor` browser runtime modules and `bridge` to strict TypeScript; adopted TypeScript
  Project References (`composite` with `target/tsbuildinfo/`) so clean-checkout typecheck and
  ESLint run without `dist/`, and widened `@alpha2-sh/editor` `peerDependencies.react` to `>=18`.
- Unified workspace `clippy.toml` generation via `scripts/generate-clippy-configs.mjs` (adding
  `crates/text/clippy.toml`), added macOS PR `alpha2-apple-media` and `alpha2-mobile` tests,
  complete WASM clippy coverage and non-blocking PR advisory checks,
  expanded Valgrind (`alpha2-os`, `alpha2-native-gpu --lib`) and Miri (`alpha2-plugin-abi`,
  `alpha2-plugin-sdk`, plugin fixtures) suites, upgraded fuzz targets (`OggS` audio prefix,
  `compose_template`, `audio_worklet`), added `fuzz/deny.toml`, and aligned workspace lockfiles.

### Fixed

- Lint reports keyframes no shown time reaches in the style of a text generator's runs
  (`text[i].style`), such as a keyed `font_scale`; it did not visit run styles.
- Eliminated `alpha2-host serve` stdin reader deadlocks by failing requests immediately with
  `RESOURCE_LIMIT` when queued bytes exceed 256 MiB, enqueuing zero-byte EOF and error frames
  unconditionally, exiting cleanly on `Requests` drop, and bounding per-request `extract.ack`
  queues (capacity 4, `MAX_EXTRACT_ACK_BYTES`).
- Treated `GPU_DEVICE_HUNG` as a device fault in `alpha2-host` and migrated internal string error
  tags to typed `HostPipelineError` while preserving merged failure classification details.
- Made `Player::detach_window()` wait synchronously (up to 4 s) for native surface release with
  pre-detach seek preservation, stop-order safety, and a diagnostic plus `last_error` on timeout.
- Isolated `AbortSignal` cancellation for shared browser lazy-resource downloads in `alpha2/plugins`
  (aborting the shared fetch only when the last waiting caller cancels), and eliminated redundant
  pixel-buffer copies on the `alpha2-wasm` CPU renderer upload path.
- Added structure validation for keyed `Styled<Paint>` text style values, clarified numeric
  text/layout limits and isolated-box diagnostics (naming `blend_mode` and `clip_path`), bounded
  clip-node `shown_by` group propagation per composition, capped time-mapped `bake` keyframe
  generation at `MAX_KEYFRAMES` (`result_too_large`), and sorted and deduplicated mapped clip bake
  times.
- Fixed `alpha2.effect.halftone` to blend `ink` and `paper` in premultiplied alpha in both the WGSL
  shader and CPU kernel, and cleaned up built-in effect catalog descriptions.
- Hardened `KeptSlot` mutex discard and pause lease release, `FramesHandle::cancel()` waking
  `PauseGate`, non-panicking shader compile thread spawning, `RemoteReader` concurrent fetch cap,
  and `EngineError::Text` / `TextError` `Error::source()` chains.
- Set `Alpha2Error` fields (`name`, `code = "INVALID_INPUT"`, `fatal = false`, `path`, `problem`)
  on errors thrown by `compose-wasm`, preserved typed `ExportError` in `alpha2-host-pipeline` and
  `ExtractorError::details` JSON in `alpha2-mobile`, fixed `plugins/sdk` `testing::Instance`
  Stacked Borrows violations under Miri, and fixed four latent bugs uncovered during the
  `@alpha2-sh/editor` browser TypeScript migration.

## [0.10.0] - 2026-12-06

### Added

- A schema reference: the project document, the compose spec and the built-in effects,
  transitions and generators written as Markdown for a person or a model to read, in
  `schema/reference/`. One file per group holds a section per definition (its description, a
  table of its fields with their types, defaults and limits, one table per variant of a tagged
  union), and `index.md` and `index.json` list every definition with a one-line summary and the
  names it refers to. Its wording and file split are not a contract; the JSON Schemas are.
- The npm package `alpha2` carries the schemas and the reference as files: `alpha2/schema/*`
  (`alpha2/schema/project.v1.schema.json`, `alpha2/schema/reference/index.json`, ...) and
  `alpha2/schema/project.v1.d.ts`, the project document's types as one declaration file.
- The Python package: `alpha2.schemas` (`project()`, `compose()`, `compose_core()`, `effects()`,
  `limits()`, `easing_presets()`, `plugin_manifest()`) and `alpha2.reference` (`index()`,
  `page(path)`, `definition(topic, name)`), read from the package itself.
- The MCP server's `project_reference` tool: the project document's reference, by group or by
  definition, for an agent that reads or fixes a project.
- Each native archive holds the schemas and the reference in `share/alpha2/schema/`, and a release
  carries them as `alpha2-<version>-schema.tar.gz`, listed in `checksums.sha256`.
- Every field of the project, compose and effect schemas has a description.
- Mobile `probe`: `Alpha2::probe(ProbeRequest { paths, hash })` reads each file's container and
  parameter sets without a decoder and returns a `ProbeHandle` whose outcome lists per file the
  fingerprint a project records (displayed size, measured rate, duration, audio shape, color,
  optional SHA-256), its kind and its tracks and audio streams. The reader is
  `alpha2_host_core::probe` (the crate's `probe` feature), which needs no FFmpeg.
- Mobile `waveform`: `Alpha2::waveform(WaveformRequest { path, stream, base_bucket, levels })`
  decodes one audio stream of a file at its own rate on a library thread and returns a
  `WaveformHandle` whose outcome is the summary the browser module's `WaveformBuilder` makes: the
  frame count, the sample rate and, per level, the bucket size and each channel's `[min, max, rms]`
  triples.
- The Swift package and the Android library export the browser module's editor services under
  the same names, with the same JSON in and out: the curve, time curve and geometry services,
  caption import, font family and font checks, the loudness plan, project lint, the built-in
  effect catalog, fingerprint comparison, `conformProject`, the color pipeline fingerprint and the
  rate-control and quality level tables. `Alpha2` measures text and layout generators with the
  session's fonts (`measureText`, `textLayout` with a choice of string unit, `measureLayout`),
  answering what the browser's `TextMeasurer` answers.
- The Rust crates hold these services as JSON functions every binding calls:
  `alpha2_eval::services`, `alpha2_model::parse_captions_json`, `alpha2_engine::loudness`,
  `alpha2_assets::{compare_fingerprints_json, conform_json, color_pipeline_fingerprint_json}` and
  `alpha2_media::{resolve_rate_control_json, resolve_audio_bitrate_for, quality_levels_json}`.
- `EngineProject::layers_at` and `layers_json` list the clips a frame places, in composition
  order, without rendering: clip, track and source, whether the frame draws it, its opacity and
  transform, the corners of its layer on the canvas in pixels (from the transform the compositor
  draws with) and, for a media source of known displayed size, the corners of its contained
  picture, plus the adjustment and matte flags. They do not look inside a composition or apply
  masks, corrections or a shutter.
- `alpha2/layers`: `evaluateLayers(binding, project, time)` answers the same layers in the browser,
  through the wasm module's `evaluateLayers`, with the corners as `[x, y]` canvas pixels.
- Mobile `evaluateLayers(projectJson, ticks)` and `Player.layersAt(ticks)` answer the same layers
  JSON on iOS and Android. The player's answers for the project it was last given, without
  parsing it again, from the moment `update` returns.
- The Android library and the Swift package are release assets: each GitHub release has
  `alpha2-android-<version>.aar`, `alpha2-swift-<version>.zip`, and the XCFramework alone as
  `Alpha2FFI-<version>.xcframework.zip` with its SwiftPM checksum. `checksums.sha256` lists them,
  and each has a build provenance attestation. They are still in no package registry.
- `scripts/build-android.sh --plugins` and `scripts/build-ios.sh --plugins` build the mobile
  library with extractor plugins (the crate's `plugins` feature); the default build has none.
- Each GitHub release also has the mobile library built with `--plugins`, which loads wasm
  extractor plugins (`Plugin.load`) and runs them (`extractPlugin`):
  `alpha2-android-<version>-plugins.aar`, `alpha2-swift-<version>-plugins.zip` and
  `Alpha2FFI-<version>-plugins.xcframework.zip` with its SwiftPM checksum, listed in
  `checksums.sha256` and attested like the others. The default files stay without plugins, which
  make the library 21 to 25% larger.
- `Player.update` on iOS and Android shows a new `PlayerRequest` on a player that is already open,
  as the browser engine's `loadProject` does: the window, the device and the decoded frames and
  open decoders of every source whose media and files are unchanged are kept, the position stays
  (within the new timeline), and a playing preview goes on playing. A project that does not load is
  refused by the call and leaves the player as it was; text uses the session's fonts at the time of
  the update, and an effect resource is read again only when its declaration or file changes. The
  sound follows without a gap: the mix takes the new project at its next block, keeping the decoded
  audio of unchanged sources, and the output plays on.
- A mobile `Player` reports what it does to a `PlayerListener` (`setListener`), or as Swift
  `events()` (an `AsyncStream`) and Kotlin `events()` (a `Flow`): each frame that reached the
  window with its position, the count of updates its project had taken and whether it is exact,
  playing with or without sound, paused, ended on the timeline's last frame, and failures. Events
  come on a thread of the player's own; frame events coalesce to the latest for a slow listener.
- `Player.playWith(PlayOptions)` on iOS and Android plays a range, looped or ending on its last
  frame, at any rate other than 0, backwards when negative. Frames are timed by the engine's
  playback clock (the browser's), by the sound at 1x and by the wall clock, silently, at other
  rates; late frames are dropped and counted. A loop at 1x sounds without a gap at the wrap: the
  preview mix renders the range over and over and the picture follows the heard position round it.
- `Player.setAudioLevels(enabled)` on iOS and Android meters the preview's sound as the
  browser's `subscribeAudioLevels` does: each mixed block's peak and RMS per channel for every
  track and bus and the master reach the listener as `PlayerEvent.AudioLevels` when the block is
  heard; a seek drops the levels of what was mixed and not played.
- `PlayerRequest.previewScale` and `Player.setPreviewScale(scale)` on iOS and Android set the
  size the preview renders at relative to the project's, with the browser preview's range
  (0, 8] and default 0.5; a change drops the frames prepared at the old size and draws again.
- Runtime WGSL effects on iOS and Android. `ExportRequest`, `StillsRequest`, `ExtractRequest` and
  `PlayerRequest` take `effectsJson`, the desktop host's `effects` as a JSON array, and register the
  definitions as the desktop host does: one id and version defined twice differently is refused, a
  definition that does not compile fails with `EFFECT_ERROR` only a request or frame that draws it,
  and the CPU renderer refuses them. A player update that repeats a definition unchanged keeps its
  compiled shader and drops the ones it no longer lists.
- Mobile exports take the desktop host's rate settings: `ExportRequest.frame_rate` (the project's
  when unset), `video_quality` (a quality level, or an explicit bitrate with a mode and an optional
  quantizer) and `audio_quality` (a level or bits per second), resolved and refused as the desktop's
  `frameRate`, `videoQuality` and `audioQuality` are. The report adds `frameRate`,
  `videoRateControl`, whose `applied` names the form the encoder ran, and `audioRateControl`.
- Mobile exports write 10-bit HEVC: `ExportRequest.bit_depth` takes 8 or 10 with the desktop's
  refusals, and 10 bits reach `VideoToolbox` and `MediaCodec` as P010 (Android 13 and later). A GPU
  whose intermediate stores 8 bits refuses 10-bit output, as on the desktop. The report adds
  `bitDepth`.
- Mobile exports normalize loudness: `ExportRequest.loudness` takes a target in LUFS and a true-peak
  ceiling with the desktop's ranges, defaults and refusals, and the report's `loudness` has the
  desktop's shape. The two passes are `alpha2_host_core::render_project_audio_normalized`, which
  answers a `LoudnessOutcome`; the desktop host keeps its own driver.
- Mobile exports write audio without video and stems: `ExportRequest.include_video` false writes
  the mix alone to MP4, Matroska or WebM, or to WAV as `pcm-f32`, `pcm-s24` or `pcm-s16`, and
  `stems` writes up to 32 tracks or buses as their own files beside any export, read before the
  master, with the desktop's checks. `alpha2_container::WavWriter` writes the desktop's WAVE
  header bytes, and `alpha2_host_core::audio_file::AudioFileSink` writes a file without video.
  `ContainerError::field` names the request field an error is about.
- Mobile `frames`: `Alpha2::frames(FramesRequest, FramesListener)` makes pictures of the timeline at
  the times an app lists, as the extract contract delivers them (RGBA8 with straight alpha, sRGB,
  top row first, the canvas scaled so its longer side is at most `size`), in time order on the
  session's kept renderer, and hands each to the listener as it is made, or writes it to a PNG
  file. An entry that fails is reported with its index and the rest go on; the `FramesHandle`
  cancels and its outcome summarizes the run with its timings. `FramesRequest.from` names the
  timeline or one video or image source, drawn alone at its source times on the same renderer as
  the timeline draws a clip of it, displayed and scaled as an extractor is given its pictures; a
  still answers at every time and a time past the end the last frame.
- Mobile `StillsRequest.size` draws the project at a canvas size, as the desktop host's still
  `size` does.
- Lint `sub_frame_clip` reports a clip on the timeline for less than one project frame, which is
  what times written in seconds rather than ticks look like once the document is valid.
- Document diagnostics: `diagnose` takes a project, a compose spec, a compose template or a
  plugin manifest as text and answers every problem it finds in one report, each with a stable
  `code`, the `path` of the value, its place in the text, one sentence, help lines, the section of
  the schema reference it concerns and, where it is known, fixes as edits. Text that is not JSON
  is recovered (code fences, prose around the document, trailing or missing commas, comments,
  single quotes, `True`/`None`/`NaN`, cut text) and checked on; `fix: true` applies the fixes that
  cannot change the document's meaning. `valid` is the engine's own verdict. The report is also
  rendered as plain text for a model to read. [`docs/diagnostics.md`](docs/diagnostics.md)
  describes it.
- The Rust crate `alpha2-diagnose`: a document tree with places in the text, a JSON reader that
  recovers, a walker over the JSON Schema subset the published schemas use, advice and fixes, and
  the report with its text rendering. `alpha2_model::diagnose_project`,
  `alpha2_compose::{diagnose_spec, diagnose_template, diagnose_json}` and
  `alpha2_engine::extract::diagnose_manifest` are built on it.
- `schema/diagnostics.v1.schema.json` (the report) and `schema/diagnostic-codes.v1.json` (every
  code with its severity, level and summary); the schema reference gains `diagnostics/codes.md`,
  and Python `alpha2.schemas` gains `diagnostics()` and `diagnostic_codes()`.
- `alpha2` (npm): `diagnoseProject` in `alpha2/project`, `diagnoseSpec` and `diagnoseTemplate` in
  `alpha2/compose`, and the report's types in `alpha2/diagnostics`.
- The host protocol's `diagnose` operation (`document`, `text`, `options`, `fonts`) answers the
  report without a GPU; `@alpha2-sh/node` has `client.diagnose(request)` and the command
  `alpha2-node diagnose FILE`.
- Python: `alpha2.diagnose_project`, `alpha2.compose.diagnose`, the report's types in
  `alpha2.diagnostics`, and `python -m alpha2 diagnose FILE`, which prints the text, writes the
  fixed document with `--fix --output`, and exits 1 when the document has an error.
- Mobile: `diagnoseProject`, `diagnoseSpec` and `diagnoseTemplate`.
- Compose compile warnings carry codes (`lint.overlapping_motions`, `lint.starts_after_end`,
  `lint.skipped_caption_blocks`, `lint.captions_without_word_times`) in `diagnose_spec`;
  `compile` answers the same `path: message` strings as before.

### Changed

- **Breaking:** template lint answers diagnostics: `lintTemplate` (JavaScript, now `Diagnostic[]`;
  the `TemplateIssue` type is gone), `alpha2.compose.lint_template`, the host `compose` action
  `lint` and the MCP server's `lint_template` answer the report's diagnostics, and the codes are
  `template.param_type`, `template.unknown_param` and `template.unused_param` instead of
  `param-type`, `unknown-param` and `unused-param`. Paths of unused parameters are
  `template.params[i]`.
- **Breaking:** Python `validate_project` and mobile `validateProject` answer one `path: message`
  line per error, every error and not only the first; the `InvalidInput` problems of mobile
  `export` and `stills` are written the same way. `ProjectBuilder.build()` and `lint_project`
  raise `ValueError` with the diagnostics' text rendering.
- **Breaking:** the MCP server's `describe_project` answers `{summary, valid, diagnostics, text}`
  (was `{summary, problems}`) and takes `fix`, which adds the `fixed` project; a refused `check`
  or render answers the spec's diagnostics, the text first.
- The wasm modules grow with the diagnostics: the main module by about 516 KB, the compose module
  by about 499 KB.
- **Breaking:** mobile `conform` checks media as the desktop host's `conform` does and runs as a
  job: `Alpha2::conform` returns a `ConformHandle` whose outcome is `{catalog, report}`, the asset
  catalog of what the device finds and the conform report for the request's `purpose`, which is
  now read. The `{sources: [{id, path, readable, reason}]}` result is gone. `ConformRequest` gains
  `frames` for image sequences.
- **Breaking:** mobile `Plugin.load` has no `allowNative` parameter: the mobile library runs only a
  plugin's wasm artifact, and refuses a plugin that has none with `PLUGIN_NATIVE_REFUSED` when it
  loads.
- **Breaking (Rust):** `alpha2-mobile`'s `PlayerRequest` and `ExportRequest` are no longer `Eq`:
  they hold floats (the preview scale, a loudness target). The Swift structs and Kotlin data
  classes still compare by value.
- **Breaking (Rust):** `alpha2_host_core::preview_audio`'s `Mixer` and `PreviewAudio` are generic
  over their audio sources instead of boxing them, `Mixer::block` takes the number of frames to
  mix, and `PreviewAudio::start` takes the loop range and whether to measure levels.
- Mobile `stills`, `frames` and timeline extraction draw on a renderer the session keeps: it opens
  with its device and built-in shaders on the first call and serves later calls one at a time,
  registering each call's runtime effects and effect resources by difference. `memoryWarning` and
  `pause` let go of it (when the call holding it ends), and a renderer whose device was lost is
  replaced.
- The MCP server's `compose_reference` answers sections of the reference (Markdown, with the names
  each refers to) instead of slices of the JSON Schema. With no argument it lists the reference's
  groups, the node types with their summaries, the effects by group, the templates and the themes;
  `definition` also answers the project types a compose section refers to.
- Mobile `Player.seek` shows frames while a drag moves, where seeks sent faster than a frame
  decodes showed nothing until the drag stopped. A newer seek lets the frame in flight finish when
  it asks for a time at or after it and at most two seconds ahead, and a frame that does stop
  keeps its decoder's place, so the next seek decodes on from there instead of from the keyframe.
  Every frame shown is still the exact frame for its time. A seek back that lands in the keyframe
  interval a stopped decode was in decodes on from where it stopped. After a seek back while
  paused, or while playing backward, the frames a decode passes on its way to the one asked for
  are kept too, nearest it first, within half the preview's frame budget after a seek and all of
  it while playing backward, so a backward drag or reverse play shows them without decoding from
  the keyframe again.

### Fixed

- Mobile `Player`: a clip under an effect that reads a resource, such as a 3D LUT, drew nothing,
  because the player never registered the project's `effect_resources`. The player now registers
  them when it attaches, and a resource it cannot read goes to `lastError` while the rest of the
  project plays.
- iOS: a still, a seek or an export that started at a sync sample of an HEVC file with open GOPs,
  as iPhones record, failed as corrupt input, because the leading pictures after that sync sample
  were sent to VideoToolbox without the pictures they reference. A decode that starts at a sync
  sample now leaves those pictures out, as H.265 specifies for a stream that starts there, on iOS
  and Android alike.
- macOS and iOS: a picture that a `VideoToolbox` software decoder could not decode failed the
  call as an adapter error; it is now damaged input, which the `strict` decode policy reports and
  `tolerant` skips, as for the hardware decoders.
- `wasmtime` 50.0.4 for RUSTSEC-2026-0633 to RUSTSEC-2026-0648.

## [0.9.0] - 2026-12-02

### Added

- Value curves on numbers. A keyframe `interpolation` of `{ "type": "value_bezier", "leave",
  "arrive" }` is a cubic Bezier in (time, value) whose control points are `leave` above the
  keyframe's value and `arrive` above the next one's, in the property's own unit, so it can move
  between two equal keyframes and keeps its slopes when a keyframe's value is edited. With `x1` and
  `x2` (given together) the control points sit at those fractions of the segment; without them they
  sit at one third and two thirds and the segment is a cubic Hermite curve. An animated number and a
  `float` effect parameter take it; every other value type refuses it when the document is read. A
  value curve may overshoot; the property's range is applied after it, as for `cubic_bezier`.
- Keyframes say what they do outside their range: `before` and `after` on a `keyframes` value, each
  `hold` (the default, not written), `linear` (continue at the slope the curve has at that end),
  `repeat`, `repeat_offset` (each pass starts where the last ended) or `ping_pong`. Under `after:
  repeat` and `repeat_offset` the last keyframe's time shows the first keyframe's value, so the
  keyed range is an exact period. `linear` is refused where a value only holds (text, `enum` and
  `bool` effect parameters) and `repeat_offset` where a value has no difference to add (colours,
  paints, paths, layout lengths, text).
- `split` values: a `Vec2` value, a position and a `vec2` or `vec4` effect parameter can be `{
  "mode": "split", "channels": [...] }`, one animated number per component, each with its own
  keyframes and times, any curve kind including `value_bezier`, its own `before` and `after`, or its
  own data binding. A split position has no spatial path. Paths in reports name a channel as
  `<property>.channels[i]`, `bake` takes one as its target, and `bindableProperties` lists them.
- `steps` and `points` curves, for an `easing` and for a keyframe `interpolation` of every value
  type: `{ "type": "steps", "count", "position" }` is CSS `steps()` with `position` `start`, `end`
  (the default), `none` or `both`, and `{ "type": "points", "points": [{ "x", "y" }] }` is CSS
  `linear()`, straight lines from (0, 0) through at most `MAX_EASING_POINTS` (256) points to (1, 1).
  A step count is at most `MAX_EASING_STEPS` (65,536). A stepped keyframe segment is placed by whole
  ticks: a step starts on the first tick at or after its exact time.
- Positions on a path: a position can be `{ "mode": "path", "path", "distance" }`, a point
  `distance` of the way along a path of one subpath with 2 to `MAX_MOTION_PATH_VERTICES` (256)
  vertices, measured by arc length as it shows on screen. `distance` is an animated number
  (keyframes with any curve, or a data binding, which `bindableProperties` lists); it is clamped to
  `0..=1` on an open path and wraps on a closed one. `orient: "path"` on visual properties adds the
  direction of the position's path to `rotation_degrees`, along the spatial curve between keyframes
  or along a `path` position's path.
- Named easings and springs. `alpha2_model::easing_presets` makes an easing from a name (`named`:
  the CSS names, `step-start`, `step-end`, and `ease-in-`, `ease-out-` or `ease-in-out-` before
  `sine`, `quad`, `cubic`, `quart`, `quint`, `expo`, `circ`, `back`, `elastic` or `bounce`), from a
  function (`sampled`, a `points` table within a tolerance) or from a spring (`spring`, with the
  seconds it takes to settle). `EASING_PRESETS` in the TypeScript and Python packages holds all 37,
  generated from the engine (`schema/easing-presets.v1.json`); `alpha2/curves` adds `easingPreset`
  and `springEasing`.
- Compose easings take every name above, the CSS functions `cubic-bezier()`, `steps()` and
  `linear()`, and `{ "type": "spring", "stiffness", "damping", "mass", "velocity" }`; an entrance or
  exit with a spring and no `duration` lasts the spring's settle time. `keys` take `before` and
  `after`.
- Constructors for the curve kinds and modes. TypeScript `alpha2/project`: `valueBezier(leave,
  arrive, x1?, x2?)`, `steps(count, position?)`, `easingPoints(points)`, `split(...channels)` and
  `keyed(keyframes, { before, after })`. Python: `value_bezier`, `steps`, `easing_points`, `split`,
  `before=` and `after=` on `keyframes`, and `orient=` on `visual`. The layout builder takes a
  `split` scale.
- `alpha2/curves` npm export, for a graph editor: the keyframe curve arithmetic bit for bit as the
  engine's (`cubicBezierAt`, `valueCurveAt`, `curveValueAt`, `stepsAt`, `pointsAt`,
  `timeHandlesValid`, `timingCurveBetween`, `valueCurveBetween`), and services computed by the
  engine's own code: `curveSegments` (the control points of each segment, the same for a timing
  curve and the value curve that draws the same line), `sampleCurve` (value and velocity per
  second), `curveRange`, `insertKey` and `insertPointKey` (a keyframe that changes neither the curve
  nor, for a position, the path and the speed along it), `toValueCurves` and `toTimingCurves`,
  `autoTangents` (`smooth`, `monotone`, `flat`, `linear`), `curveFromSpeedInfluence`,
  `curveFromSlopes`, `curveFromHandlePoints`, `containCurve`, `materializeCurve` (extrapolation
  written out as keyframes) and `pathAngle`. `motionPath` in `alpha2/geometry` draws a `path`
  position. The Rust functions are `alpha2_eval::curves`. `curveFromSpeedInfluence` follows the
  formula the After Effects scripting community documents and is not checked against the
  application.
- `@alpha2-sh/editor` re-exports `cubicBezierAt`, `valueCurveAt` and `curveValueAt`, and its
  keyframe edits (`moveKeyframe`, `removeKeyframe`, `setInterpolation`, `setHandles`,
  `setKeyframeValue`) keep a value's `before` and `after`.
- Gain and pan curves in sound step and turn on their own sample under every extrapolation and
  inside `steps` segments: at a wrap of `repeat` or `repeat_offset`, a turn of `ping_pong`, a
  repeated keyframe and a jump of `steps`, for clip, track, bus, send and master faders
  (`alpha2_eval::next_knot`).
- Time curves. A clip's `time_map` of `{ "type": "curve", "keyframes", "before", "after" }` keys the
  source time over timeline time, so one clip holds speed ramps, holds and backward play. A keyframe
  is `{ "time", "source_time", "interpolation" }`, with every interpolation kind a number takes (a
  `value_bezier`'s `leave` and `arrive` in ticks of source time) and the extrapolation words of
  animated numbers; 2 to `MAX_KEYFRAMES` keyframes, values inside the clip's `source_range`, and at
  most `MAX_KEYFRAMES` segments played counting repetitions. The shown tick is exact: integer
  arithmetic for `hold`, `linear` and `steps`, 64-bit floating point then a floor for the curved
  kinds, the same natively, in the browser and in `clipSourceTime` of `@alpha2-sh/editor`. A
  two-keyframe line over the clip is `forward` bit for bit, equal values are a `freeze`, and a line
  with `after: "repeat"` is a repeating `loop`. A falling curve shows the instants it names and is
  not `reverse`, which mirrors by frame. A falling stretch costs what a reversed clip costs to
  decode: a seek per frame on the mobile streams and the WebCodecs adapter.
- Sound on a time curve. Resampled along the curve, with the filter following the speed, backward
  where the curve falls and silent where it stands still, with 5 ms fades into and out of still
  parts and at a `repeat` wrap. With `audio.preserve_pitch` each rising or falling stretch is
  time-stretched on its own, and sounds granular near a turn or along a very slow ramp;
  `audio.pitch_cents` shifts either. The mix is the same bits in any block size, after a seek,
  natively and as wasm, under a new pinned hash.
- Data read through a clip, captions from a source's words, and `remove_ranges` and `split_at`
  ranges on a source's clock follow a time curve: a word is shown in every stretch that passes it.
  `split_at` and `remove_ranges` cut a clip on a curve exactly; each part keeps the keyframes that
  decide it.
- `alpha2/edit` on a clip with a time curve: `split` windows the keyframes as the engine does,
  trims, rolls and slides change the timeline range only (such a clip can always be extended),
  `slip` moves every `source_time` inside the source range, `retime` scales the keyframe times and
  refuses a length that would put two keyframes on one tick (the new code `collapsed_time_map`),
  and moves and ripples carry the keyframes.
- Time curve services in `alpha2/curves` and `alpha2_eval`: `timeCurveFromSpeeds` (a curve from
  speed points, within one tick of the integral of the speed), `sampleTimeCurve` (source time and
  speed for any time map), `timeCurveSegments`, `clipStretches`, `insertTimeKey`,
  `timeAutoTangents`, and `clipSourceTimes`, `clipTimelineRanges` and `clipTimelineTimes` (the
  engine's map from timeline time to source time and back). Rust: `time_curve_from_speeds`,
  `sample_time_curve`, `time_curve_segments`, `clip_stretches`, `insert_time_key`,
  `time_auto_tangents`, `TimeCurve`, `ClipTimes::timeline_ranges` and `timeline_times`, and
  `ValueBezier::value_between`, `end_slope_between`, `part_between` and `rebased_between` for a
  curve between 64-bit ends. `alpha2/curves` adds `wideValueCurveAt` and `wideValueEndSlope`.
- Compose: `media.speed_points` (`[{ "at", "speed" }]`, a speed that changes over a video's node,
  whose natural length is the time the speeds take to play the trimmed range) and `media.reverse`.
  The builders take a time map: `timeMap` in the TypeScript clip options, `time_map=` in Python's
  `clip`, and `speed_points=` and `reverse=` on Python's `compose.Media`.
- Frame mix. `frame_interpolation: "mix"` on a clip of a video track, and on a `media` node of a
  composition, shows the frame presented at the source time and the one after it, added in the
  project's blend space by how far the time lies between their timestamps, which smooths slow
  motion, time curves and a source whose frame rate is not the project's. `hold` stays the default,
  and a clip that does not mix asks for, decodes and uploads exactly what it did. The last frame of
  a source is shown alone, a mixing clip is not packet copied, and a capability report names
  `features["frames.following"]`. Compose: `media.frame_interpolation`; Python:
  `Media(frame_interpolation=...)`; editor: `clip.update` takes the field. Browser: a frame need
  carries `following: true`, `followVideoFrame` and `holdVideoFrame` link or end a pair, a decoder's
  refill answers `following`, and `FrameSupply` asks its decoders for it; a supply that ignores it
  leaves the frame missing. Native exports report `performance.decodeSeeks` and
  `performance.decodeConversions`.
- `docs/animation.md` states what every interpolation kind, extrapolation word and mode means, what
  a property clamps, how curves are evaluated to the same bits everywhere, how sound follows them,
  the editing services and the conversions from other tools, and time curves: the shown tick, the
  sound, edits and the speed services.
- Rust, for curves. `alpha2_model`: `ValueBezier` (`between`, `reversed`, `rebased`),
  `SegmentShape`, `Extrapolation`, `Steps`, `StepPosition`, `EasingPoint`, `MotionPath`, `Orient`,
  `time_handles_valid`, `Animated::keyed`, `AnimatedPoint::keyed`, `Animated::<f32>::is_valid`,
  `AnimatedPoint::is_valid`, `CubicBezier::reversed` and `slope`, and `end_slope` on `CubicBezier`,
  `ValueBezier` and `Interpolation`. `alpha2_eval`: `next_knot` and `path_angle`.
  `alpha2_geometry::spatial::cut_along`.
- **Breaking:** generator effects. A generator gains the form `{ "type": "effect", "effect": { id,
  version, params, resources } }`: a registered generator draws the whole picture from no input, as
  a generated source's `generator` or a composition's generator node. Its parameters are constant or
  keyframed in picture time (the source time a clip selects, composition time in a node, plus a
  media node's `start`) and take no data. An id under `alpha2.` must name a built-in generator; any
  other id is the host's and is checked when drawn. Hosts and engines of 0.8.x refuse documents that
  use it.
- Four built-in generators, each with a GPU shader and a CPU kernel:
  `alpha2.generator.fractal-noise` (layered value noise: `kind` smooth or turbulent, `scale`,
  `stretch`, `complexity`, the number of layers, `sub_influence`, the weight of each layer against
  the one before, `sub_scaling`, its size against the one before, from 0.25 to 1 with finer detail
  the smaller it is, `evolution`, `contrast`, `brightness`, `seed`),
  `alpha2.generator.cellular-noise` (`kind` distance, edges or cells, `scale`, `jitter`,
  `evolution`, `seed`, `invert`), `alpha2.generator.checkerboard` (`size`, `color_a`, `color_b`) and
  `alpha2.generator.grid` (`size`, `line_width`, `color`, `background`). All take `offset` and
  `rotation`, which place the pattern. None moves by itself: animate `evolution`, `offset` or
  `rotation`. A generator whose parameters do not change is drawn once and reused.
- A host registers its own generators where it registers effects: an effect definition of `kind:
  "generator"` whose WGSL body defines `generate(uv: vec2f) -> vec4f`, through the browser binding
  (`compileEffect`, `registerCompiledEffect`), the `effects` field of host requests and the Rust
  renderer. It declares no named inputs. The CPU renderer draws the built-in generators and refuses
  a host generator when a frame draws it, as it refuses runtime effects; `projectRuntimeEffects()`
  lists it.
- Compose `generator` node (`generator`: an effect use such as `{ "effect": "fractal-noise",
  "scale": 4 }`, with `at`, `duration`, `inset`, `enter`, `exit`; `Generator` in the Python
  builder): the generator's picture scaled to the node's area, its ramps and keys over the node's
  time. Short names are the built-in generators'.
- **Breaking:** motion blur for moving layers. `settings.shutter` is the part of each frame during
  which motion is recorded (`angle_degrees`, 360 being one frame, default 180; `phase_degrees`,
  where the interval starts from the frame time, default -90; `samples`, a power of two from 2 to
  64, default 16), and a clip on a video track or a composition `transform` node with `motion_blur:
  true` is drawn as the average of its transform's placements (position, scale, rotation, opacity)
  across it, in the project's blend space. The picture placed is the one at the frame time, so video
  content, shape and text animation, generator and effect parameters are not blurred. A layer that
  does not move during the interval stores the bytes it stores without the flag; a moving one is
  averaged from the smallest power of two of samples that is at least the project pixels its fastest
  corner travels, at most `samples`, whatever the render size. The blurred layer keeps its blend
  mode, transitions and mattes; an adjustment clip's samples place its coverage and a matte clip's
  place the matte. A transform node's interval is one project frame of composition time. Hosts and
  engines of 0.8.x refuse documents that use either field.
- Previews cap the shutter's samples: `QualityProfile::shutter_samples` (8 in the preview profile,
  the project's in export), `setPreviewShutterSamples` on the browser engine and
  `PlayerRequest.shutter_samples` on iOS and Android; below 2, marked layers are drawn unblurred. A
  blurred layer's samples are added in one pass and stored once on every renderer, so a renderer
  that stores 8 bits between passes averages from as many samples as any other and draws the layer
  within a code of a half-float renderer; where its faint edges then meet what is under them, an
  8-bit renderer stays within 10 codes of a half-float one and differs between devices, as with any
  soft edge it stores.
- Compose: `motion_blur` on a `group`'s `transform` and on `media` and `text` nodes (their entrance,
  exit and zoom), and `shutter` on the video; `Media`, `Text` and `Video` in the Python builder take
  them, and `ProjectBuilder` takes `shutter`.
- **Breaking:** a composition `time_offset` node shows its `input` as it is `offset` ticks of
  composition time later (earlier when negative): every node the input is drawn from is sampled at
  the shifted time (settings, generators, media reads, the time an effect reads, the interval of a
  transform marked `motion_blur`), and a `clip` node under it shows the clip at the matching
  timeline time, `offset * den / num` of the clip's composition scale away and rounded toward zero,
  through the clip's time map, transparent outside the clip. Offsets nest and add, and the same
  nodes read without an offset are unaffected, so an echo or a trail is offsets merged with falling
  opacity and a frame difference is an offset under a difference blend. Bypassed, the node passes
  its input through unshifted. Hosts and engines of 0.8.x refuse documents that use it.
- A `time_offset` node's input may not reach a `group_input`, nor the `clip` node of a composition
  that an adjustment clip or a clip of a composition source shows (`ModelError::InvalidTimeOffset`,
  `INVALID_INPUT`). A clip's masks, matte, correction and transform stay at the frame's own time,
  and so does the motion blur of a clip marked `motion_blur`.
- Each video read through a `time_offset` node (a `clip` node of a video clip, a `media` node) is a
  frame need of its own with the step's path as its reader (`earlier/clip`), so it has a decoder
  cursor of its own: `frame_needs`, `ActiveIndex::source_reads` and `peak_source_reads`, the
  browser's `frameNeeds` (`readerId`) and the native host's decoder session count include them. A
  still or a generated picture under an offset costs only its drawing.
- Lint: `motion_blur_without_motion` reports a clip or transform node marked `motion_blur` whose
  position, scale, rotation and opacity are all constants, and `many_shifted_reads` a clip that
  reads one video at more than four other times.
- `@alpha2-sh/editor`: graph commands, `inputKeys`, `graphIssues` and `shownSources` know the
  `time_offset` node, and `shiftedTimelineTime(clip, tick, shift)` gives the timeline time such a
  node reads the clip at.
- `@alpha2-sh/editor`: `clip.update` sets `motion_blur` (`false` removes it), and the browser
  bridge caps the preview's shutter samples with `previewShutterSamples` and
  `setPreviewShutterSamples` (default 8, `0` unblurred, `null` the project's), in worker and
  main-thread previews alike; diagnostics report it beside `previewScale`.
- Audio buses. A project names buses under `audio.buses` (at most 64), each with `gain`, `pan`,
  `muted`, `solo` and `effects` like a track's. A track and a bus each have an `output` (a bus;
  absent is the master) and up to 8 `sends`: a copy at its own animated `gain` into a bus, taken
  after the fader and pan (`post_fader`, the default) or before them (`pre_fader`). Outputs, sends
  and effect keys must form no cycle. Every sum adds its inputs in a fixed order (tracks in timeline
  order, then buses in `audio.buses` order; an output before its sends), so a routed mix is
  bit-identical on every platform, for every block schedule and after a seek. Latency stays
  compensated inside the engine: a path that is read earlier than another waits in a delay line, and
  that delay counts toward `MAX_AUDIO_DELAY_MS`. Bus and send gains take data bindings
  (`bindableProperties` lists `gain`, `pan` and `sends[n].gain` for a `{ kind: "bus" }` owner and
  `audio.sends[n].gain` for a track), and their keyframes move with timeline edits as the master
  gain's do.
- Mute and solo follow the routing. A muted track or bus is silent on its output, its sends and as a
  key. With a solo, an output or send is heard when its source is soloed or fed by a soloed track or
  bus, or its target is soloed or feeds one: soloing a track hears it through its output and its
  sends, soloing a bus hears what flows into it and only through it. A bus that is both fed by one
  soloed node and feeds another passes all it receives.
- Keyed effects. `compressor` takes an optional `sidechain` (`{ "track": id }` or `{ "bus": id }`)
  and follows that node's level instead of its own input; the new `ducker` effect requires one. The
  key is the node's signal after its effects and before its fader and pan, aligned with the effect's
  own input wherever the effect sits in a track's, a bus's or the master's chain. Solo does not
  silence a key. A clip's effects take no key.
- Animated effect parameters. An equalizer band's `frequency_hz`, `q` and `gain_db`, a compressor's
  `threshold_db` and `ratio`, a ducker's `threshold` and `depth_db` and a reverb's `mix` take
  keyframes or a data binding like `gain` and `pan`. Each is evaluated at every 32nd sample of the
  effect's own input, counted from timeline zero, and the effect moves in a straight line between
  two such points, so the sound is the same for every block schedule and after a seek; a jump or a
  wrap of the curve is a ramp of 32 samples. Values between keyframes are clamped to the parameter's
  range; a keyframe outside it is refused. `bindableProperties` lists the parameters
  (`audio.effects[0].threshold_db`, `effects[1].bands[0].gain_db`), and their keyframes move with
  timeline edits.
- More audio effects. `eq` bands take five more shapes: `low_shelf`, `high_shelf`, `notch`,
  `band_pass` and `all_pass` (shelves use `q` and `gain_db`). `compressor` takes `knee_db` (0 to 24,
  a quadratic soft knee), `makeup_db` (-24 to 24), `detector` (`peak` or `rms`) and
  `detector_filter` (one static filter before the detector; with a high-pass, a de-esser); a
  compressor that sets none of them sounds as before, bit for bit. New: `expander` (a downward
  expander with `range_db`, `hold_ms` and `lookahead_ms`; a gate at a high `ratio`; takes a
  `sidechain` and a `detector_filter`), `delay` (`time_ms` 1 to 2,000, `feedback` up to 0.95, `mix`;
  its time counts toward `MAX_AUDIO_DELAY_MS`) and `matrix` (`left: [ll, lr]`, `right: [rl, rr]`,
  each -4 to 4: width, swap, mono, polarity, balance). Their levels and shapes animate like the
  others'. The audio effect budget (`MAX_AUDIO_EFFECTS`, `MAX_AUDIO_DELAY_MS`) counts bus effects,
  and as delay the lookahead each output, send or key waits for a longer path.
- Audio taps and levels. `setAudioTaps` (JSON of `{ node: { track } | { bus }, tap }`, at most 32)
  chooses tracks and buses to read beside the mix, before (`pre_fader`) or after (`post_fader`, the
  default) the fader; after `renderAudio`, `audioTapChannel(index, channel)` holds each tap's
  samples, sample for sample in line with the mix, read before the master. A tapped track or bus is
  mixed even when a solo leaves it out; a muted one taps silence. `setAudioLevels(true)` makes
  `audioLevels()` report, for every mixed track and bus and the master, the peak and RMS of each
  channel over the block and the timeline sample measured from. Neither changes the mix. Rust:
  `AudioRenderer::with_taps`, `set_taps`, `tap_channel`, `tap_block`, `set_levels`, `levels`;
  `AudioTap`, `TapPoint`, `NodeLevels`, `MAX_AUDIO_TAPS`;
  `alpha2_host_core::render_project_audio_with_taps` writes each tap to its own sink.
- Clip pitch shift: `clips[].audio.pitch_cents` (-2400 to 2400, default 0, left out of the document
  at 0) shifts a clip's pitch without changing its length. With `preserve_pitch` the clip sounds
  that far from the source's pitch, without it that far from the pitch its speed gives. The read is
  a time stretch followed by band-limited resampling, each left out when its factor is exactly 1, so
  a clip at 0 cents mixes the samples it mixed. Formants move with the pitch: the shift is fit for
  speech and for intervals of a few semitones; music and wide intervals sound rougher. Loops and
  freezes ignore it, as they ignore `preserve_pitch`. Builders: `pitchCents` on `clip()`
  (TypeScript), `pitch_cents` on `clip()` (Python) and on a compose `media` node
  (`Media(pitch_cents=)`; a video that loops refuses it, as it refuses a speed).
- A clip whose read time-stretches (it keeps its pitch at a speed other than 1, or shifts its pitch)
  counts as one effect toward the 8,192 a project holds at once, in the engine and in the TypeScript
  validator alike. A shift of whole octaves that a speed cancels (`preserve_pitch` at speed 2 with
  1,200 cents) is the plain resampled read and counts none.
- Exports without video. A host export request with `includeVideo: false` (`alpha2-host export
  --no-video`, `exportProject` with an `AudioExportProjectRequest` in `@alpha2-sh/node`,
  `export_audio` and `python -m alpha2 export --no-video` in the Python package, `video: false` in
  the editor's browser export) writes the project's mix alone, over the range the same request
  covers with video. The host opens no renderer, GPU device or video encoder for it, so it completes
  on a machine with no GPU adapter; its result (`NativeAudioExportResult`, `AudioExportResult`)
  reports `renderer`, `adapter` and the video fields as `null`, `frames: 0`, and
  `performance.realTimeFactor`, and its progress counts samples (phase `samples`). A video codec,
  `alpha`, `bitDepth` or `videoEncoder` together with `includeVideo: false` is refused. A ten-minute
  stereo project exported to float WAVE about 480 times faster than real time on a workstation.
- The `wav` container and the PCM audio codecs `pcm-f32` (default for `wav`), `pcm-s24` and
  `pcm-s16`. Integer samples are `sample * 2^(bits - 1)` rounded to nearest, ties to even, clamped;
  no dither. A layout other than mono or stereo is written as WAVE_FORMAT_EXTENSIBLE with its
  channel mask. An `mp4` export without video may end in `.m4a` (the file carries the `M4A ` brand);
  `mov`, `mkv` and `webm` outputs without video keep their extensions.
  `capabilities.encode.containers` lists `wav`, and each entry gains `audioOnlyExtensions`.
- Stems: `stems` on an export request (`--stem track|bus:<id>[:pre]=<path>` on the command line)
  writes a track's or a bus's signal, post-fader or pre-fader, as its own audio file beside the
  output, each with its own container, codec and quality; at most 32. A stem is read before the
  master, so it carries no master effects, gain, loudness normalization or limiter. The result lists
  them in `stems`. A stem of an export with video is written in a pass of its own before the export
  renders and is moved into place after the output; without video the stems are moved into place
  first, in the order listed, then the output.
- Every export result reports `audioFrames`, the samples per channel written (`null` when the
  source's audio packets were copied).
- Browser: `MediabunnyAudioSink` in `alpha2/mediabunny` writes a file of sound alone (`wav` with a
  PCM codec, or one AAC or Opus track in MP4, MOV, MKV or WebM), and `MediabunnySink` writes `wav`
  with a PCM codec; `alpha2/containers` adds `isPcmAudioCodec` and
  `containerFromAudioOnlyExtension`. The editor's browser export takes `video: false`, `stems`, the
  `wav` container and the PCM codecs, and its export artifact lists `stems`.
- **Breaking:** an audio extractor over the timeline runs. `input.from: "timeline"` with an audio
  extractor is supplied the project mixer's output on every surface (native host, mobile, browser)
  instead of failing with `INVALID_INPUT`: the master output after the master effects, gain and
  limiter, as an export of the project mixes it, without an export's `loudness` normalization. The
  mix is stereo at the project's sample rate, converted to the rate the extractor reads by the
  engine's resampler; a `mono` extractor gets the mean of left and right and `source` both channels.
  Past the last clip the sound is what the mixer gives there. The data is anchored to the timeline.
  A client that relied on the refusal to fall back to a source extraction now gets timeline-anchored
  data.
- `input.node` (`{ "track": id }` or `{ "bus": id }`) and `input.tap` (`post_fader`, the default, or
  `pre_fader`) on an extract request read a track or a bus in place of the master output: the same
  taps stems and meters read, before the master, mixed whatever is soloed and silent when muted.
  Both are refused outside timeline audio, `tap` without `node` is refused, and a `node` that is no
  track or bus of the project is refused before anything is decoded (`INVALID_REQUEST` from the
  host, `INVALID_INPUT` from `runExtractor`).
- `alpha2/extract`: `runExtractor` takes `timelineAudio`, a function that mixes blocks of the
  timeline's sound; `engineTimelineAudio(engine, supply)` makes one over an engine with the project
  loaded, and `mediaAudioSupply(engine, media, wasm)` uploads what each block reads from the
  sources' files. `ExtractRun.input` has `node` and `tap`. The wasm `ExtractSession` has
  `timelineMixWanted`, `supplyTimelineMix` and `supplyTimelineAudio`, and its `timeline_audio` need
  carries `tap`.
- `@alpha2-sh/editor`: `bridge.extract` supplies the timeline's sound to an audio extractor or
  plugin, mixed on an engine of its own on the page or for the extraction worker, and
  `extractCapabilities().inputs.audio` lists `timeline`. A timeline that plays sound the browser
  cannot decode refuses such a run with `unsupported_media`.
- `alpha2.silence` 1.2.0 and `alpha2.transcribe` 1.2.0 read the timeline as well as a source, as
  `alpha2.beats` does: pauses, words and beats of the edit rather than of one file.
- Rust, for audio. `alpha2-model`: `AudioBus`, `AudioSend`, `SendTap`, `AudioNodeRef`, `BusId`,
  `Project::audio_routing` (`AudioRouting` with its edges in summing order, `alignment`, `liveness`
  and `liveness_tapped`), `AudioEffect::sidechain`, `for_each_param` and `AudioEffectParam`,
  `Detector`, `DetectorFilter`, `ChannelMap`, `AudioRead`, `AudioProperties::read`,
  `Clip::audio_read`, `impl From<f32> for Animated<f32>`, `DataOwner::Bus`, `ErrorSubject::Bus`,
  `TimelineOwner::Bus`, and the limits `MAX_AUDIO_BUSES`, `MAX_AUDIO_SENDS`, `MAX_PITCH_CENTS`,
  `MAX_CHANNEL_GAIN`, `MAX_KNEE_DB`, `MAX_MAKEUP_DB`, `MAX_EXPANDER_RANGE_DB`, `MAX_HOLD_MS`,
  `MAX_DELAY_MS`, `MAX_DELAY_FEEDBACK` and `MAX_MATRIX_GAIN`. `alpha2-audio`: `DelayLine`,
  `Expander`, `Delay`, `Matrix`, `CompressorSettings`, `Compressor::keyed`, five more `BiquadKind`s,
  `CONTROL_INTERVAL`, `Controls`, `ControlLane`, `ControlSpan`, `Processor::control` and
  `control_params`, and `ProcessorChain::push_keyed`, `process_keyed`, `process_controlled`,
  `process_in_place_controlled`, `latency_from` and `key_slots`.
- Rust, for audio files and timeline audio. `alpha2_media`: `PcmSampleFormat`, `pcm_integer`,
  `ExportAudioCodec`, `Container::Wav`, `ExportFormatRequest`, `ExportFormat`,
  `Container::audio_only_extensions`, `audio_mime_type` and `from_audio_only_extension`.
  `alpha2_native`: `NativeAudioFileSink`, `NativeAudioEncodeSink`, `AudioFileConfig`,
  `AudioFileCodec`, `NativeWavEncodeSink::create_with_format`. `alpha2_engine`:
  `export_effective_range`, `extract::TimelineAudioRead` (the blocks of the project mix a timeline
  audio need asks for, with the resampling and the mono mean, shared by every surface) and
  `extract::TIMELINE_MIX_BLOCK`. `alpha2-host-core`: `timeline_audio::TimelineAudioSupplier`.
- `audioRouting` in `alpha2/project`: the routing the engine mixes, as `Project::audio_routing`
  and `AudioRouting::liveness` resolve it, or every problem that stops it from resolving. It gives
  every track and bus in mixing order, every output, send and effect key with whether it carries
  signal under mute and solo, and whether each track and bus is heard and mixed.
  `tests/cases/audio-routing-corpus.json` holds both to the same answers.
- Preview meters in `@alpha2-sh/editor/browser`: `subscribeAudioLevels(listener)` on the bridge
  calls `listener` with `{ timelineSample, frames, nodes: [{ node, peak, rms }] }` for every block
  of preview audio once it is heard, output latency and the audio offset included, whether the
  preview renders in a worker or on the main thread. `node` is `{ track }`, `{ bus }` or `"master"`.
  The engine measures levels only while a listener is subscribed.
- `pathToKeys` in `alpha2/curves` (`alpha2_eval::curves::path_to_keys`): a position on a path
  written as position keyframes over a range, tracing the same path at the same speed. The
  distance is cut where it turns back and where it passes a vertex, each part becomes the piece of
  the path it covers with its own timing curve, and the result is off by at most the travel of one
  tick next to a cut. `alpha2_geometry::spatial::segment_fractions` gives where each segment of a
  path starts as a fraction of its length.

### Changed

- **Breaking:** `tracks[].audio.ducking` is removed; ducking is an effect. `"ducking": {
  "sidechain_track": "voice", "threshold": 0.05, "depth_db": -12, "attack_ms": 20, "release_ms": 300
  }` becomes, at the end of `tracks[].audio.effects`, `{ "type": "ducker", "sidechain": { "track":
  "voice" }, "threshold": { "mode": "constant", "value": 0.05 }, "depth_db": { "mode": "constant",
  "value": -12 }, "attack_ms": 20, "release_ms": 300 }`. The sound of a track ducked by a track that
  is not itself ducked is unchanged; a ducked track that is itself another ducker's key is now read
  after its own ducker (the key is the node's signal after all its effects), where the key was the
  track before its ducking. Compose's `duck_under` compiles to that effect, and a spec sounds as
  before.
- **Breaking:** the animating parameters of audio effects are tagged objects, never bare numbers:
  `"threshold_db": -18` becomes `"threshold_db": { "mode": "constant", "value": -18 }`, and likewise
  a compressor's `ratio`, a reverb's `mix` and an equalizer band's `frequency_hz`, `q` and
  `gain_db`. Times and sizes stay numbers (`attack_ms`, `release_ms`, `lookahead_ms`, `room_size`,
  `damping`).
- **Breaking:** `clips[].audio.channels` is replaced by `channel_map`, which gives each of `left`
  and `right` a list of `{ channel, gain }` terms over the channels of the clip's audio stream (gain
  from -16 to 16, 1 when absent; terms naming one channel add; an empty row is silence; a mono
  project plays the average of the rows), so swap, mono sum, polarity inversion and a custom fold of
  a surround source are maps. `"channels": [3]` becomes `"channel_map": { "left": [{ "channel": 3
  }], "right": [{ "channel": 3 }] }` and `"channels": [2, 3]` becomes `{ "left": [{ "channel": 2 }],
  "right": [{ "channel": 3 }] }`; both play the same samples as before. Conform refuses a map over a
  channel the file does not list. In Rust, `MAX_SELECTED_CHANNELS` is replaced by
  `MAX_CHANNEL_GAIN`, and `ChannelMap::mono(3)` and `ChannelMap::pair(2, 3)` build the two forms.
- **Breaking:** `clips[].audio.fade_shape` is replaced by `fade_in_shape` and `fade_out_shape`, each
  `linear` or `equal_power`; set both to the old value to keep the sound.
- **Breaking:** `ModelError::InvalidDuckingSidechain` is replaced by
  `ModelError::UnknownAudioSidechain` and `ModelError::AudioRoutingCycle`; a track keyed by itself
  is a cycle. Routing adds `InvalidAudioBus`, `InvalidAudioSend`, `UnknownAudioBus`,
  `DuplicateAudioBus` and `TooManyAudioBuses`. The TypeScript validator's messages follow (`track t
  keys an effect from unknown track x`, `track t is on an audio routing cycle`).
- **Breaking:** the AudioWorklet master record is version 2. `encodeMasterAudio` writes it and the
  worklet module refuses a version 1 record, so a page must load the worklet module of the package
  it encodes with. `encodeMasterAudio` throws a `RangeError` for a master effect with a `sidechain`
  and for a master effect parameter that is not a constant; preview such a master through
  `configureEngineMixedAudio`.
- **Breaking:** `capabilities.encode.containers[].defaultVideoCodec` is `null` for a container that
  holds sound only (`wav`), and `video` is empty for it. Clients that read the list as containers of
  video must skip those entries (`ContainerCapability.defaultVideoCodec` may be `null` in
  `@alpha2-sh/node`). In `alpha2`'s TypeScript, `ExportContainer` includes `"wav"`,
  `ExportFormatError.reason` has new values and the container policy's `defaultVideoCodec` may be
  `null`.
- **Breaking (Rust):** audio. `alpha2_model::Ducking`, `TrackAudio::is_silenced` and
  `Timeline::any_solo` are removed (use `AudioRouting::liveness`). The animating fields of
  `AudioEffect` and `EqBand` are `Animated<f32>` (`4.0.into()` for a constant) and `EqBand` is no
  longer `Copy`; `AudioEffect::Compressor` gains `knee_db`, `makeup_db`, `detector`,
  `detector_filter` and `sidechain`; `AudioEffect`, `EqBandKind` and `BiquadKind` gain variants;
  `AudioProperties` gains `pitch_cents` and `alpha2_compose::spec::Media` gains `pitch_cents`
  (struct literals need it, `..Default::default()` or `Media::new`). `Compressor::new` takes
  `CompressorSettings` (`Compressor::new(CompressorSettings::new(-18.0, 4.0, 5.0,
  80.0).lookahead(2.5))`), and `ChainError` gains `NotKeyed`. `ProjectAudioRequest` gains `taps`
  (`&[]` for none); `alpha2_engine::extract::RequestInput` gains `node` and `tap` (with
  `audio_tap()`) and `Need::TimelineAudio` gains `tap`.
- **Breaking (Rust, Python):** `alpha2_media::resolve_export_format` takes an `ExportFormatRequest`
  and returns an `ExportFormat` whose `video` is an `Option` and whose `audio` is an
  `ExportAudioCodec`. `Container::default_video_codec` returns an `Option`,
  `Container::audio_codecs` returns `ExportAudioCodec`s, and `ContainerError` has new variants. The
  Python native module's `resolve_export_format` takes `include_video` and `include_audio` and
  returns the video codec as `None` for an output without video.
- **Breaking:** `cubic_bezier` accepts every `x1`, `x2` for which the curve never runs backwards in
  time, not only `0..=1`: `x1` up to 4/3 and `x2` down to -1/3, each only with a partner that keeps
  time increasing (`x1 >= 0`, `x2 <= 1`, and `x2 >= x1` or `(x1 - x2)^2 <= x1 (1 - x2)`). No valid
  document becomes invalid, and every project and compose spec valid in 0.8.1 renders the same bits.
  `validateProject` follows; a consumer that assumed `0..=1` (an export to CSS) clamps for itself.
- **Breaking (Rust):** curves. `Interpolation::amount` is replaced by `Interpolation::shape`, which
  returns a `SegmentShape` (`Hold`, `Amount(f64)`, or `Value(ValueBezier)`), since a value curve has
  no amount. `Interpolation` gains `ValueBezier`, and `Easing` and `Interpolation` gain `Steps` and
  `Points` (`Interpolation: From<Easing>`); both are `Clone` and no longer `Copy`, and their
  `shape`, `is_valid` and `apply` take `&self`. `Animated::Keyframes` and `AnimatedPoint::Keyframes`
  gain `before` and `after` (build them with `Animated::keyed` and `AnimatedPoint::keyed`, match
  them with `{ keyframes, .. }`); `Animated` and `AnimatedPoint` gain `Split` and `AnimatedPoint`
  gains `Path`; `VisualProperties` gains `orient` (struct literals need it or
  `..Default::default()`). `TimelineValue::via_clip` and `via_clip_mut` are replaced by the visitors
  `via_clips` and `via_clips_mut`, since a split value can read through more than one clip.
  `AnimatedValue` gains `VALUE_CURVES`, `INTERPOLATES`, `OFFSETS`, `SPLIT`, `takes_value_curve` and
  `extrapolates`.
- **Breaking (TypeScript, Python):** the `Interpolation` union gains `value_bezier`, `steps` and
  `points` and the `Easing` union `steps` and `points`; a keyed `Animated` / `Keyframed` value gains
  `before` and `after`; `Animated<T>` and `AnimatedPoint` gain the `split` mode and `AnimatedPoint`
  the `path` mode; `PointKeyframe.interpolation` is a `TimingInterpolation`, which leaves
  `value_bezier` out. Exhaustive switches stop compiling.
- **Breaking (`@alpha2-sh/editor`):** `setHandles` no longer clamps the time handles to `0..=1`; it
  takes every pair the engine does and throws `invalid_curve` (class `INVALID_INPUT`) for a curve
  that runs backwards in time or has a handle that is not finite. `handlesOf` takes the two keyframe
  values as optional arguments and gives a value curve's handles in the same fractions when they
  differ; it returns nothing for a value curve between equal values and for `steps` and `points`.
- `CubicBezier::between` (and the ripple edits that use it) no longer clamps the time coordinates of
  a curve's part into `0..=1`: the part of a curve such as `cubic-bezier(0.9, 0, 0, 1)` is now
  exact, and its `x1` or `x2` may lie outside `0..=1`.
- A ripple (`remove_ranges` with `ripple`, and the TypeScript `rippleDelete`, `rippleTrim`, `retime`
  and `insert`) keeps every kind of bus curve exactly, so it can write other keyframes than 0.8.1
  did: a `value_bezier` segment is cut by subdivision, a `cubic_bezier` part that ends where it
  began keeps its bulge as a `value_bezier`, a cut of a `steps` or `points` segment may add more
  than one keyframe, and a bus value whose `before` or `after` repeats (or continues `linear` where
  the edit reaches) is first written out as keyframes over the old timeline, since the edit changes
  the keyed range a repetition is measured by. Keys the edit writes stay inside the property's range
  (`0..=MAX_GAIN`, `-1..=1`): a curve that leaves it is keyed where it crosses the edge and held
  there, which is what was rendered. An edit that would write more than `MAX_KEYFRAMES` keyframes
  for one value is refused with `result_too_large` (`EditError::TooManyKeyframes`; TypeScript
  `EditErrorCode` gains `result_too_large`).
- The lint's `unreached_keyframe` counts every keyframe of a repeating value as reached wherever its
  repetitions are shown, and the two keyframes of an end that continues `linear`.
- The compose message for an unknown easing lists every name it now takes.
- Python `is_animated` knows every mode (`constant`, `keyframes`, `split`, `path`, `data`), so
  `lift` and the builders pass a split, path or data value through instead of wrapping it as a
  constant; `map_values` returns those modes unchanged.
- A keyed number is read faster than in 0.8.1 (one linear sample 7 ns against 12, one cubic Bezier
  sample 27 against 30 on a workstation), and no result changes. A number keyframe is 48 bytes in
  memory, 32 before.
- **Breaking:** `schema/effects.v1.json` and the catalog every surface returns (`builtinCatalog()`,
  `effectCatalog`) gain a third list, `generators`, beside `effects` and `transitions`. A consumer
  that enumerates the catalog's keys sees a new one.
- **Breaking (Rust, TypeScript):** `EffectKind` gains `generator` in `alpha2-model` and in
  `alpha2/effects` (`alpha2-render`'s already had it), and `BuiltinEffectCatalog` gains
  `generators`. In Rust, `Generator` and `GeneratorIssue` gain `Effect`, `EffectOwner` gains
  `Source`, `NodeOp` gains `TimeOffset`, `StepOp` gains `ShiftedClip { shift }`, `LintIssue` gains
  `MotionBlurWithoutMotion` and `ManyShiftedReads`, and `ModelError` gains `UnknownSourceResource`,
  `InvalidShutter` and `InvalidTimeOffset`; `FrameDesc` has `shutter`, `ActiveClip` has `motion`,
  `Clip`, `NodeOp::Transform` and `StepOp::Transform` have `motion_blur`, `ProjectSettings` has
  `shutter` and `QualityProfile` has `shutter_samples`. `RenderGraph::add_sum` adds a node that
  places one source by up to `MAX_SUM_PLACEMENTS` (64) placements and stores their sum once;
  `RenderNodeKind` has `Sum` and `GraphError` has `TooManyPlacements`. Exhaustive matches add an arm
  and struct literals a field. Error codes are unchanged (`INVALID_INPUT`).
- No stored byte of an existing project changes: the shutter does nothing unless a clip or a
  transform node is marked, and generator effects and time offsets are new constructs.
- A `time_offset` node counts toward `MAX_INLINED_NODES` as one plus the nodes it draws again (those
  its input reads up to the next `time_offset` nodes), and each one on a path of inputs adds one to
  the nesting depth held to `MAX_COMPOSITION_DEPTH`. The two limit errors now read "nests
  compositions and time offsets more than 64 deep" and "... counting each group and composition
  source as the nodes it draws and each time offset as the nodes it draws again".
- `alpha2_render::builtin_generator_definitions()` lists the built-in generators, and
  `Renderer::register_builtins` registers them. A registration that declares named inputs on a
  transition or a generator is refused with a message that names both.
- The cost of motion blur is its samples: each one filters the picture as an unblurred layer does.
  On the GPU a blurred full-frame layer adds little (an export of a fast full-frame turn at 64
  samples took 1.2 times as long as the unblurred one); a layer shown much smaller than its picture
  pays its filter taps once per sample (an export of 20 moving stickers at a tenth of their
  picture's size, 8 samples each, took about 3 times as long). On the CPU renderer a 1080p layer
  costs a few milliseconds per sample: the same exports took about 40 times and about 10 times as
  long as unblurred, and a full-frame pan at 2 samples about twice.
- The CPU renderer draws small filtered layers and turned layers faster, with the same bytes: a
  small region is split over the threads by its cost, and the turned sampler divides less.
- A routed mix costs its passes: 32 tracks through 8 buses with two sends each mixed in about 1.25
  times the time of the same tracks and effects without buses, 170 to 197 times faster than real
  time in blocks of 1,024 at 48 kHz on a workstation. Eight taps added 2 percent to that mix and
  levels 11 percent.
- `@alpha2-sh/editor`'s `graphIssues` stops walking an unvalidated draft once it has walked
  `MAX_INLINED_NODES` nodes, as the engine's planner stops planning one.

## [0.8.1] - 2026-12-01

### Changed

- `alpha2-host` has the same defaults on every OS. Windows now decodes video in
  hardware where the device and the stream allow it (`auto`; it was `software`) and chooses its
  adapter as Linux and macOS do (`ALPHA2_GPU_ADAPTER=auto`; it was `performance`): on a machine
  with several GPUs the one that encodes the most codecs on the GPU renders, which can be the
  integrated one. Pictures of a default export there can differ from 0.8.0 by a code, as they do
  between decoders and adapters. `--video-decode software` and `ALPHA2_GPU_ADAPTER=performance`
  give the earlier behaviour. The adapter report no longer says where `auto` would have rendered.
- Hardware decode runs two decoders at once by default and at most four
  (`ALPHA2_DECODE_CONCURRENCY`) on every OS; macOS ran three and took no more.
- A GPU-resident export hands frames to the encoder one at a time on every encoder unless
  `ALPHA2_ENCODE_QUEUE_DEPTH` asks for a queue; Vulkan Video queued two.
- The memory check before an export counts the renderer's pictures as system memory on every
  integrated GPU and software adapter; it counted them on Metal only, so an export that could not
  fit was not refused on other such adapters.
- HEVC sources with an auxiliary alpha layer decode in hardware where the device decodes HEVC,
  still opaque and reported `alpha-dropped`, instead of always on the CPU. On macOS they stay in
  software: VideoToolbox returns their base layer range-converted.
- VP9 sources with alpha decode their colour in hardware where the device decodes VP9, and the
  alpha stream in their blocks with FFmpeg's own `vp9` on the CPU beside it, instead of both with
  `libvpx-vp9`, which leaves `decode.sourceDecoders`; `decode.alpha` lists `vp9` on every runtime.
  Their frames reach the renderer as 4:2:0 planes with an alpha plane instead of 8-bit RGBA, so
  colour conversion and chroma upsampling move to the GPU and pictures may differ from 0.8.0 by a
  code or two. A block without its alpha is damage to that packet, and a stream tagged with alpha
  whose blocks carry none decodes opaque and reports `alpha-dropped`. `hardware-required` refuses
  a VP9 alpha source, whose alpha plane decodes on the CPU.

## [0.8.0] - 2026-11-28

### Added

- **Breaking:** a composition `key_mix` node replaces its `backdrop` by its `input` by its
  `opacity` times its `mask`'s alpha (`(1 - k) backdrop + k input`, the whole picture when `mask`
  is unconnected); bypassed, it passes the backdrop through. Hosts and engines of 0.7.x refuse
  documents that use it.
- **Breaking:** adjustment layers. A source of kind `adjustment` (an id and its kind, nothing
  else) backs clips on video tracks that have no picture of their own. Such a clip draws its
  composition with its `clip` nodes reading everything composited beneath it (lower tracks with
  their transitions, and captions on earlier tracks, over the project background), meets the
  result with that scene by its blend mode, and mixes it in by its opacity over the frame, cut by
  its masks and placed by its transform, which move the area it affects and never the scene. An
  adjustment with no effect or at opacity 0 leaves every byte as it was. It takes no matte and is
  no clip's matte, and a transition from or to it is `alpha2.transition.fade`, run on the composed
  scenes. Hosts and engines of 0.7.x refuse documents that use it.
- Compose `adjustment` node (`effects`, `opacity`, `blend`, `at`, `duration`; `Adjustment` in the
  Python builder): in a sequence or an overlay it is an adjustment clip over everything before
  it; in a `group` it adjusts only the children before it. Wrapped in a `mask`, its outlines
  limit it; it takes no `matte`.
- `alpha2.transcribe` 1.1.0 runs whisper.cpp on the GPU on Apple silicon (Metal), about 1.2x to
  2.6x faster there by model size. A new param `device` (`auto`, the default, or `cpu`) turns it
  off. Words and times can differ from the CPU's in a fraction of a percent of words, as they do
  between CPUs. A model file whisper.cpp refuses after the plugin's own check accepted it no longer
  leaves its buffers allocated, which with Metal made the process abort when it exited.
- `ExtractResult.sourceDecode`: how the browser decoded each source of an extraction.
- `scripts/sign-macos-host.sh` signs an unpacked macOS archive for an application with its own
  identity (every library, then the programs, hardened runtime, timestamp), verifies the signatures
  and checks that the host answers `capabilities`. `release/macos/` holds the two supported
  entitlement sets (library validation on; `disable-library-validation` on the host), and
  `docs/native.md` describes the procedure and what each set means for replacing the FFmpeg
  libraries and for Cisco's OpenH264. Release archives stay ad hoc signed.
- A text style's `background` takes `padding` per side (a number as before, a CSS shorthand string
  of one to four numbers such as `"0.1 0.3"`, or `{ top, right, bottom, left }`, each 0 to 2 font
  sizes), a corner `radius` (0 to 2 font sizes, capped at half the box's shorter side) and a
  `border` (`width` up to 0.5 font sizes, `color`, and a `dash` of 1 to 16 lengths with an
  `offset`, as SVG `stroke-dasharray`) drawn inside the box and hidden where another line's box
  covers it. A number padding draws the same box as in 0.7.x; hosts and engines of 0.7.x refuse
  documents that use the new fields.
- Text animators: `advance_follows_scale` makes a character's advance follow its animator's
  horizontal scale, pushing the rest of its line apart (After Effects' Scale with Tracking,
  computed exactly), the line re-aligned and never re-broken; a scale below 1 pulls the others
  in. Text styles, caption style patches and layout nodes (`text_animator_grouping`,
  `text_animator_pivot`) gain `animator_grouping` (`character`, the default, `word`, `line`,
  `all`, as After Effects' Anchor Point Grouping) and `animator_pivot` (`{ x, y }` fractions of
  each group's box, as CSS `transform-origin`; `{ x: 0.5, y: 0.8 }` is the baseline's centre).
  A text with a pushing animator wraps, fits and clamps at its width over the largest factor its
  animators can widen an advance by, so its lines fit at their largest moment; text and layout
  measurements report it as `advanceHeadroom`. `WasmTextRasterizer.rasterize` takes
  `advanceHeadroom`, `animatorGrouping`, `animatorPivot` and a cluster state's `advanceScale`.
  Hosts and engines of 0.7.x refuse documents that use these, the `reveal`, the box `extent` and
  the `highlight` below.
- Text animators: `reveal` (`progress`, `angle_degrees`, `feather`) wipes each unit in along a
  straight edge, as a linear wipe: across the character, word, line or whole text that
  `animator_grouping` makes the unit, in the unit's own frame so the edge scales and turns with
  it. A unit selected by `w` shows `1 + w (progress - 1)` of itself, 0 hiding it and 1 showing it
  whole exactly. Fill, strokes, decorations and color glyphs are cut alike, shadows follow from
  the revealed glyphs, and background boxes are not cut. Several reveals intersect.
  `WasmTextRasterizer.rasterize` takes a cluster state's `reveals`.
- A text style's `background` takes `extent`: `line` (the default), `revealed` (from each
  line's first to its last revealed character that is not white space, so a typewriter's box
  grows with it; run backgrounds then show only behind revealed characters) or `block` (one box
  over the whole layout box, `max_width` wide). A character is revealed while it is shown, not
  scaled to nothing and not hidden by a reveal.
- Text styles and caption style patches gain `highlight` (`color`, `padding`, `radius`,
  `border` as a background's, `transition` up to 10 s, `easing`, `gap`: `hold` or `hide`): a
  box over the timed run being said that slides from run to run, drawn over the background and
  under the glyphs. Lint `highlight_without_timed_runs` reports one over a text without timed
  runs. `WasmTextRasterizer.rasterize` takes a `highlight` with `steps` (`{ run, progress }`)
  and a background `extent`.
- `WasmTextMeasurer.layoutText`, Python `TextMeasurer.text_layout` and Rust
  `alpha2_layout::text_layout`: where a text generator's lines, words and grapheme clusters lie
  (boxes, em boxes, baselines, ink and font sizes, in canvas fractions), at the fitted size and
  after the clamp, before animators. Cluster ranges count UTF-16 code units in JavaScript, code
  points in Python and bytes in Rust.
- `WasmTextRasterizer.rasterize`'s `background` takes `padding` as four sides, `radius` and
  `border`.

### Changed

- **Breaking:** text runs carry a style (rich text). A run's `style` sets its own `font_family`,
  `font_weight`, `font_style`, `font_scale` (its size as a multiple of the text's font size, from
  0.1 to 10, keyframes in the holder's time), `letter_spacing`, `fill`, `strokes`,
  `background_color`, `underline` and `line_through` over its caption cue's, text generator's or
  layout node's style, as a CSS inline box does. Runs of another face, size or spacing are shaped
  apart with their neighbours as context and wrap with the rest; each line is as tall as its
  largest run (CSS 2.1 10.8), at least the text's own size, and a keyframed `font_scale` lays the
  text out again as it changes. Text styles and caption style patches gain `font_style`
  (`normal`, `italic`, `oblique`), `underline` and `line_through`. Faces match style before
  weight (CSS Fonts 4); a face without italics is slanted by 14 degrees, color emoji stay upright.
  Decorations take the font's own position and thickness. A text draws in at most 16
  `(family, weight, style)` selections. A layout node's `text` is a string or runs, whose runs take
  a static `style` only. Hosts and engines of 0.7.x refuse documents that use any of these.
- **Breaking:** a text holds up to 8 strokes (was 4, still at most 0.5 font sizes together) and
  every gradient up to 16 stops (was 8), in text, shapes, fills and layouts.
- **Breaking:** imported WebVTT and SRT `<b>`, `<i>` and `<u>` are drawn bold, italic and
  underlined, as WebVTT applies CSS to them; the runs keep their `b`, `i` and `u` classes.
- A text's background boxes and run backgrounds follow its characters where tracking (and an
  animator's push) place them: a tracked line's box grows with the line and re-aligns with it,
  where it kept the line's untracked extent before.
- **Breaking:** `WasmTextRasterizer.rasterize` takes `runs` (text with per-run family, weight,
  style, pixel size, letter spacing, fill, strokes, background color and decorations) in place of
  `text`, and a `clamp`; a request with both or neither of `text` and `runs` is refused.
- **Breaking:** `alpha2-host --renderer gpu` (`ALPHA2_RENDERER=gpu`, the clients' `renderer: "gpu"`)
  no longer renders on a software adapter (lavapipe, llvmpipe, WARP, SwiftShader) unless
  `ALPHA2_GPU_ADAPTER` pins it. Without a hardware adapter the host does not start: it fails with
  `GPU_INIT_FAILED`, now a permanent failure (class `INVALID_INPUT`), naming every adapter it saw
  with its backend and whether it is a software one, and the two remedies (`--renderer cpu`, or the
  pin); `details.adapterChoice` carries the records, with the new reason `no-hardware-adapter`.
  Results and `capabilities.gpu` report `softwareAdapter`. `auto` is unchanged.
- An export that pins an encoder taking GPU frames only (`h264_vulkan`, `h264_d3d12va`) on a host
  whose shared device was not made fails with `GPU_OUTPUT_UNAVAILABLE` naming that device and why
  it was not made, instead of `INVALID_INPUT` "video encoder ... is unavailable".
- **Breaking:** the capability report (`alpha2-capabilities`) is version 3 and names the engine's
  `release` and the project `schema_version` it reads (`projectSchemaVersion`), in the native host
  and in the browser. The host's `state` details and `status` result add `projectSchemaVersion`
  beside `hostVersion`. Packages and the host still work together only within one release; the
  host protocol document and the `alpha2`, `@alpha2-sh/node` and `@alpha2-sh/editor` READMEs now
  state that policy.
- **Breaking:** an extraction's progress says which part of the run it is in and how far each pass
  has read by time. Every report has `stage` (`begin`, `pass` or `end`) and the pass's `covered`
  and `span` in ticks, so a pass over source frames, whose `total` is `null`, has a fraction too. A
  report is now also sent before the extractor's `begin`, when each pass begins and before its
  `end`; a consumer that took every report for a delivery must read `stage`. This holds for
  `runExtractor`, the host protocol, `@alpha2-sh/node` (`ExtractProgress`) and the Python client
  (`ExtractProgress`, now with `stage`, `covered` and `span`). In Rust, `PassProgress` has `span`
  and `covered` and is `#[non_exhaustive]`, and `ExtractSession::stage` and `progress_json` are
  new.
- `alpha2-host serve`, `export` and `conform` take `--media-origins none|<https origins>` (default
  `none`) and `--media-private-addresses refuse|allow` (default `refuse`), the origins remote media
  may be read from and whether an address that is not global unicast may be connected to; no
  request can widen them. `capabilities` reports them as `remoteMedia`. New protocol codes
  `MEDIA_REFUSED`, `MEDIA_TLS_FAILED`, `MEDIA_UNREACHABLE`, `MEDIA_BUSY` (with `retryAfterMs`),
  `MEDIA_RANGE_UNSUPPORTED`, `MEDIA_REJECTED` and `MEDIA_CHANGED`, each with `details.source`,
  `details.url` (without user info, query or fragment) and `details.status` when the server
  answered.
- `alpha2-host` reads an `https:` URL in a request's `assets` or `resources` by byte range from an
  origin `--media-origins` lists, without downloading the file first: signed object-store URLs
  work as they are. The server must answer ranges with a numeric total and name a strong `ETag` or
  a `Last-Modified`, which every later range sends back, so a file that changes during a request
  fails it (`MEDIA_CHANGED`) instead of mixing versions. Redirects are followed only to listed
  origins, a `404` or `410` at the first request conforms `offline`, transient failures are tried
  again, and a read with no byte for 30 seconds fails (`MEDIA_UNREACHABLE`); such a wait is never
  taken for a stalled decoder. New request fields `memory.remoteCacheBytes` (the per-request block
  cache, 64 MiB by default) and `remoteContentHash: "skip" | "verify"` (whether a remote original
  whose project records a hash is read whole and hashed; `--remote-content-hash` on the command
  line), and `performance` counters `remoteBytes`, `remoteRequests`, `remoteRetries` and
  `remoteReadWaitMs`. The render cache keys a remote source by origin, path, validator and
  length, so a new signature of the same object is a hit. A `conform` reading a remote source can
  be cancelled.
- `@alpha2-sh/node` takes `remoteMedia: { origins, privateAddresses }` and the Python client
  `remote_media={"origins": [...], "private_addresses": ...}`, passed as `--media-origins` and
  `--media-private-addresses` to every host they start. `python -m alpha2 mcp` refuses a media URL
  a tool argument or a spec names as outside its roots, before any host call.
- **Breaking:** `alpha2-host` reads a value of a request's `assets` or `resources` that starts with
  `https://` as a URL, and refuses one that starts with `http://` (`INVALID_REQUEST`, "only https:
  media URLs are read"). A URL there is absolute, at most 8192 bytes, with an ASCII host and no user
  info; its fragment is dropped. A URL in `proxies`, `frames`, `effectAssets`, `fonts`, an output or
  `renderCache.directory` is `INVALID_REQUEST`. Under `--media-origins none` every media URL is
  refused with `MEDIA_REFUSED` before anything is contacted.
- **Breaking:** `@alpha2-sh/node` and the Python client send a value of `assets` or `resources`
  that starts with `https://` or `http://` (any case) unchanged, where they made it a path under
  the working directory; every other value is still resolved against it.

### Fixed

- `runExtractor` failed with a bare WebCodecs `OperationError` on a source whose software decoder
  the browser lists but cannot open, though the timeline decoded it; it now decodes such a source,
  and a codec with no software decoder, with the browser's own choice of decoder.
- `runExtractor` refuses a source no decoder reads with `DECODE_UNAVAILABLE` and its `facts`, frames
  without planes with `PLANAR_DECODE_UNAVAILABLE`, and a frame that cannot be read back with
  `FRAME_UNREADABLE`, after two retries.
- `@alpha2-sh/editor`: a decode refusal keeps its `facts` across the extract worker.
- `alpha2.transcribe` 1.0.2. Its Windows artifact was built without compiler optimization and
  transcribed 2x to 7x slower than it should; the build now restores CMake's release flags under
  MSVC. A window in which whisper.cpp advanced less than 0.16 s aborted the run (`PLUGIN_TRAPPED`,
  or the host itself under `--plugin-isolation in-process`), for any model; the build now narrows
  whisper.cpp's DTW median filter there as its development branch does. whisper.cpp's error lines
  are written as plugin diagnostics.

## [0.7.0] - 2026-11-26

### Added

- Resource slots: a plugin can load a model the user already has on disk. A request fills a slot
  with `plugin.supplied` (host protocol; `supplied` in the Node and Python plugin specs and in the
  mobile `Plugin.load`); `alpha2-host` takes such files only within `--plugin-resource-root`
  (`none` by default, `any` or a directory). A directory slot offers its files by relative name,
  through links, so a Hugging Face snapshot works as it is. Files are read and hashed only when
  the plugin asks for them, and a native plugin can ask for a path (`resource_path`) for runtimes
  that open or map a model themselves. The new code `PLUGIN_RESOURCE_INVALID` names the slot and
  the reason on every surface.
- `alpha2_host_core::plugins::Isolation::Child` and `plugins::worker::main` let another Rust
  program run native plugins in a worker process of its own.
- The Node and Python clients' `plugins` option gains `isolation` and `resourceRoot`
  (`resource_root`), and their errors gain `details`.
- A plugin manifest may carry `about` (`name`, `summary`, `author`, `homepage`, `license`) and an
  output `label` and `description`, plain text for interfaces that the engine ignores; Rust reads
  them as `PluginManifest::about` and `OutputSpec::label` / `description`, the mobile `Plugin` as
  `aboutJson()`. A loader before this release refuses a manifest that has them. `pack` writes a
  plugin crate's `about.json` as the manifest's `about`, and its notices also carry the license
  files one directory below a dependency's root.
- `docs/plugin-abi.md` lists the interface annotations a `params_schema` may carry (`title`,
  `description`, `default`, `x-alpha2-unit`, `x-alpha2-step`, `x-alpha2-display` (`percent`,
  `seconds`, `db`, and `box` or `point` for object params picked on the picture),
  `x-alpha2-order`, `x-alpha2-group`, `x-alpha2-advanced`), which every params check ignores.
- `alpha2.silence` 1.1.1 carries its `about`, an output label and annotated params, and is
  published with macOS and Windows native artifacts beside the Linux one. Its outputs are
  unchanged (`descriptor.version` 1).
- `alpha2-plugin-pack merge <pack-dir>... --out <dir>` joins packs of one plugin made on several
  machines: the first pack's manifest, wasm artifact, resources and licenses with the native
  artifacts of the others. It refuses packs of another id, version, descriptor, about, resources
  or licenses, a target two packs have, and a file that differs from what its manifest pins.
- `alpha2.scenes` 1.0.1 finds the cuts between shots as instants (`cuts`, `suggest: split_at`)
  and the stretches of black (`black`, `suggest: remove_ranges`) in a video, each with a `score`.
  It compares 4x4 grids of luma histograms by earth mover's distance against a threshold that
  adapts to recent motion and requires a cut to stand out from its neighbors, so fades,
  dissolves, flashes and camera noise do not cut. Params: `sensitivity`, `min_scene_ms`,
  `black_level`, `min_black_ms`.
- `alpha2.beats` 1.0.0 finds the beats and onsets in music as instants (`beats`, `onsets`) with a 0
  to 1 `score` (`suggest: split_at`), with an onset and loudness `envelope` (`scalars` `onset` and
  `rms`, normalized over the range, `suggest: bind`): log spectral flux, an autocorrelation tempo
  within `min_bpm`..`max_bpm` and dynamic-programming beat tracking; `sensitivity` sets the onset
  threshold.
- `alpha2.track` 1.0.0 follows a box picked on one frame (`region`) through the frames each pass
  delivers, forward and backward, from sources or the timeline: its center (`center`, points) and
  its translation, rotation and scale from the picked frame (`motion`, similarity), both suggested
  for binding, with frames whose box no longer matches the picked one by `confidence` marked
  lost.
- `alpha2.transcribe` 1.0.1 finds the words spoken in audio and their times, from a whisper.cpp
  ggml model the caller supplies in its `model` slot (none is pinned), run natively on the CPU
  with whisper.cpp linked in, in any ISO 639-1 language whisper knows or `auto`. It transcribes
  30 s windows as audio arrives and joins their overlaps without repeating them; it has no wasm
  artifact. On x86-64 it needs SSE4.2, AVX, AVX2, BMI2, FMA and F16C, and `begin` fails naming
  the missing ones on a CPU without them.
- A plugin crate opts out of wasm with `wasm = false` under `[package.metadata.alpha2-plugin]`:
  `alpha2-plugin-pack` then builds native artifacts only and refuses `--no-native`,
  `alpha2-plugin-pack builds-wasm <plugin-dir>` prints whether a crate builds wasm, and
  `scripts/pack-plugins.sh --no-native` leaves the crate out.
- `alpha2-plugin-pack` builds the same artifacts from any working directory and keeps the build
  machine's paths out of them: source, Cargo home, toolchain and target paths are remapped, for
  C and C++ too where the compiler is GCC or Clang.
- `alpha2-plugin-sdk` exports the engine's tick rate (`TICKS_PER_SECOND`) and data limits
  (`MAX_DATA_*`), and `Context::number_params` reads a table of `NumberParam`s with their
  defaults and bounds.
- `alpha2/plugins` exports `parsePluginManifest`, which checks a manifest by the engine loaders'
  rules without fetching anything, the `PluginManifest` types and the manifest limits
  (`MAX_MANIFEST_BYTES`, `MAX_PLUGIN_*`, `MAX_ABOUT_*`); `LoadedPlugin` gains `about`, and
  `loadPlugin` takes `onProgress`, called as each pinned file arrives.
- `bridge.extract` takes a plugin the app loaded with `loadPlugin`, which many runs share, or a
  `fetch` beside the manifest; its `onProgress` reports the plugin's files (`phase: "load"`).
- `bridge.extractCapabilities()` says what `bridge.extract` runs (the inputs of each media, the
  artifacts, whether it fills resource slots), and `pluginProblem(manifest, capabilities)` in
  `alpha2/plugins` says why a plugin would not run there. A host's `capabilities` result reports
  its plugin policy as `plugins` (`mode`, `slots`, `isolation`), typed in `@alpha2-sh/node`.
- `bridge.extract` reads the timeline: it draws the frames an extractor asks for on a CPU renderer
  of its own at export quality, the bytes every surface reads timeline frames as. Timeline audio
  is not supplied (`INVALID_INPUT`), as on the native hosts, and a timeline that draws runtime
  effects is refused, since the CPU renderer cannot draw them.
- The browser fills a plugin's resource slots: `loadPlugin(manifest, sha256, { supplied })` takes a
  `File` for a `file` slot and a directory handle or a directory picker's files for a `directory`
  slot, checked with the native loaders' limits and reasons, and the run records the files it
  read in `made_by.plugin.supplied`. `bridge.extract` passes `plugin.supplied` on.
- `bridge.extract` runs a plugin in a worker when `runtimeAssets.extractWorkerFactory` makes one
  running the new `@alpha2-sh/editor/extract-worker` entry, so a long extraction no longer holds
  the page's thread; a cancel terminates the worker at once. `transferablePlugin` and
  `restorePlugin` in `alpha2/plugins` hand a loaded plugin to a worker without fetching or
  compiling it again.
- `bindableProperties(project, owner)` in `alpha2/project` lists the properties of a clip, track,
  transition, composition node or the master bus that data can be bound to, in the path syntax of
  `dataReferences` and `bake`, with the data kinds each reads.
- `alpha2_engine::extract`: an extractor may offer memory for the next frame
  (`Extractor::frame_buffer`, `None` by default), which a supplier fills through
  `Supplier::frame_into` and `FramePlace` (by default it supplies as `frame` does) and the session
  through `ExtractSession::supply_placed_video` and `supply_video_into`; `supply_frame` answers a
  frame need that way, as `drive` does, and `present_for_extraction_into` presents a decoded
  frame into such memory.
- The browser bridge imports, relinks and reads image sequence frames from media references,
  `{ url, name, path? }` whose URL answers `Range` requests, in place of a `File`: every reader of
  the media (probing, hashing, preview and its workers, proxies, extraction, browser export) reads
  it by range. `alpha2/mediabunny` inputs and `alpha2/media` container readers also take a
  `RangeReader` (`size`, `read(start, end)`), and `sha256Blob` anything with `stream()`.
- A native export reads a referenced file by its `path` instead of uploading it: `nativeAssets`
  gives `{ path }` for it, and the native client sends such assets in the render request's
  `paths` (`{ [kind]: { [id]: path } }`) without an upload. `NativeAsset` has either `blob` or
  `path`.
- `bridge.putProviderSource` takes `then`: commands, or a function of the new source's ID and
  opened size returning them, committed in the same undo step as the source, such as the clip that
  places it.
- `failureClassOfHttpStatus` in `alpha2/export-failure` classifies an export service's HTTP error
  status: 413 `RESOURCE_LIMIT`, 429 and 503 `RESOURCE_BUSY`, 507 `STORAGE_QUOTA_EXCEEDED`.

### Changed

- **Breaking:** `alpha2-host` runs a native plugin in a worker process of its own,
  `alpha2-host plugin-worker`, one per run, by default (`--plugin-isolation process`): a crash, an
  abort or a hang of the plugin fails its request with `PLUGIN_TRAPPED` (`details.exit` or
  `details.signal`) or `PLUGIN_LIMIT` and the host serves on, instead of ending the host. A native
  call now ends at `--plugin-call-timeout` (300 s by default) instead of retiring the host after
  three stall limits, and a cancel kills the worker at once. `--plugin-isolation in-process` keeps
  the old behavior, for debugging a plugin under a debugger.
- **Breaking:** a plugin manifest's resource is either pinned (`url`, `sha256`, `bytes`) or a slot
  the caller fills (`supplied`, with `shape` `file` or `directory`, `required`, `max_bytes`,
  `accept`). In Rust, `PluginResource` is `{ name, source }` with `ResourceSource::Pinned` or
  `ResourceSource::Supplied`. The 4 GiB total counts pinned resources only.
- **Breaking:** `made_by.plugin` gains `manifest_sha256` (required: data a plugin made before this
  release is refused and extracted again) and `supplied`, the slot files the run read by name,
  SHA-256 and length, never by path.
- **Breaking:** `alpha2_host_core::plugins::load` takes a `LoadRequest` (manifest, its SHA-256,
  params and the supplied slot paths); `Policy` gains `resource_root` (default `ResourceRoot::None`:
  no slot may be filled) and `isolation` (default `InProcess`); `PluginExtractor::made_by` returns
  the provenance with the files read, complete once the run has ended; `PluginError` and
  `ExtractorError` gain `details`. A native artifact's `Fetch::prepare_native` is called for every
  isolated run.
- **Breaking:** `HostV1` gains `resource_path`, appended under the growth rule; the SDK takes a host
  table down to `HOST_V1_BASE_BYTES` (`ALPHA2_HOST_V1_BASE_SIZE` in the C header, which tests an
  appended field with `ALPHA2_HOST_HAS`) and its `Context` gains `supplied`. The mobile
  `Plugin.load` takes `supplied` (absolute paths; a relative one is refused with
  `INVALID_REQUEST`), and `Alpha2Error::Failed` gains `details`.
- **Breaking:** `GpuSubmissionStats` gains `over_budget` (submissions still predicted over the
  submission budget: passes that could not be cut finer, and frames spread past the per-frame
  submission cap) and `budget_ms`; the host's and the
  browser's `gpuSubmissions` add `overBudget`, and the host prints a warning when it is nonzero.
  `alpha2_gpu::FrameMeasurement` gains `device_rated_ms`.
- **Breaking:** every YUV pack in `alpha2-render` (the GPU readbacks, the NV12 pack and the CPU
  renderer's packs) refuses an output color with an HDR transfer or primaries other than BT.709
  or BT.601 with the new `RenderError::UnsupportedOutputColor`, coded `INVALID_INPUT`. The packs
  follow only the color's matrix and range, so such a tag would have described other pixels than
  the planes hold. No binding requested such a color.
- **Breaking:** Display P3 sources (H.273 primaries 12, `smpte432` in WebCodecs) are converted into
  BT.709 on import, as BT.2020 sources are, instead of being read as BT.709. `ColorPrimaries` gains
  `DisplayP3` (`display_p3` in projects). Under the BT.709 output their pictures are neither
  transcoded nor packet-copied, and the packs refuse a Display P3 output color.
- **Breaking:** effect and composite passes round their results to the nearest half float, ties to
  even, before the intermediate stores them, and full edge coverage is computed exactly (one minus
  what the edges cut off). Stored values no longer drift down with every composite, blur, transition
  or edge-sampling effect, and unsharp masks no longer drift up: a pass that computes a stored value
  to within half a step stores that value. Exported codes move by at most a few half steps per pass,
  mostly at bright levels; pictures at power-of-two canvas sizes drawn through canvas-size layers
  are unchanged. The levels, lift-gamma-gain, alpha-adjust and color-controls shaders skip `pow` at
  an exponent of one, as the CPU renderer does (alpha-adjust now does too).
- **Breaking:** GPU loss reports count submissions whose completions were seen together as one
  group, whose time is their total. `SubmissionReport` and `RenderError::GpuDeviceHung` gain
  `submissions`, and a hung group's message reads "n submissions from frame F on completed
  together in t ms". The host's `failure.diagnostics.gpuSubmission` renames `maxMs` to `gpuMs` and
  adds `submissions`; the browser's `lossReport` and `GpuLossReport` add `submissions`. Both
  describe the submission that made a loss hung, else the longest recent one.
- **Breaking:** Loss reports say whether a time was measured: `SubmissionReport` and
  `RenderError::GpuDeviceHung` gain `measured`, as do the host's `gpuSubmission`, the browser's
  `lossReport` and `GpuLossReport`. A time that ends at a completion seen late is an upper bound,
  and the hung message then says "ran up to t ms in one submission" or "completed together within
  t ms".
- **Breaking:** GPU exports to layouts other than 8-bit 4:2:0 (`yuva420p`, `yuv420p10le`,
  `p010le`, `yuv422p10le`, `yuva444p10le`) pack each frame on the GPU, in the frame's submission,
  into integer planes of the output layout, and read back only those planes (2.5 to 8 bytes a
  pixel instead of the intermediate's 8, which also shrinks `stagingBytesPerFrame`). Codes are the
  CPU pack's within one at rounding ties; the CPU renderer keeps packing on the CPU. The readback
  no longer packs on the caller's thread, so `readbackPackMs` is a plane copy; `gpuPackMsPerFrame`
  covers the pack passes and their copy-out. Rust: `layout_staging_bytes` takes the `PixelLayout`
  instead of the texture format, and `Yuv420pReadback::plane_layout` returns every plane (a `Vec`).
- **Breaking:** GPU exports to those layouts render a frame and read it back in one submission
  instead of two, sample its GPU time (`gpuRenderMsPerFrame`, `gpuPackMsPerFrame`) and report the
  submit stages (`frameQueueSubmitMs` and the other stage fields).
  `gpuTimeUnavailable` tells apart an export that drew no frame on the GPU, one that drew too few
  for one to be sampled, and one whose samples were not read back in time. Rust:
  `GpuFrameRenderer` gains the required `render_frame_layout_readback`, `Renderer` gains
  `render_graph_layout_readback`, and `FrameGpuTimes` gains `timed_frames` and `unread_frames`.
- **Breaking:** an export's in-flight plan gives up encode channel slots, down to a rendezvous,
  before it gives up a frame in flight: where the in-flight budget holds the requested readbacks
  beside the least the encoder side needs, they are kept (ProRes 4444 at 3840x2160 under the
  default budget now keeps two frames in flight and no queued frame, where it kept one and one).
  A pinned encode queue depth (`ALPHA2_ENCODE_QUEUE_DEPTH`) still keeps its slots first.
- **Breaking:** `Nv12PlaneTargets` takes default views of the NV12 plane textures instead of the
  textures, and `HardwareEncodeInput::planes` returns the views it keeps with its plane textures,
  so packing or repacking a frame into an encoder's planes creates no texture view.
- **Breaking:** `runExtractor` takes no `plugin`: a plugin's extractor records `made_by.plugin`
  itself (`Extractor.madeByPlugin`), with the slot files that run read.
- **Breaking:** the browser's `loadPlugin` checks the whole manifest as the native loaders do
  (unknown fields, URLs, limits, the descriptor's rules) before it fetches a file, and refuses a
  file as soon as more bytes arrive than the manifest pins. `LoadedPlugin.descriptor` is the
  descriptor as the engine reads it, with `max_size`, `block_frames` and `params_schema` filled
  in.
- **Breaking:** `alpha2-native-gpu`'s Metal import takes a raw `CVPixelBufferRef`
  (`SharedMetalContext::import_pixel_buffer`, `pixel_buffer_planes`, `MetalImportError`) under a
  new FFmpeg-free `iosurface-import` feature for every Apple target; `import_surface` and
  `encoder_planes` remain as the `hwdevice` adapters on macOS.
- **Breaking:** `alpha2_host_core::export::export_video` takes the renderer together with
  optional `EncoderTargets`; `VideoEncodeBackend` and `VideoSink` gain `lender`, which lends
  encoder input buffers (`LentBuffer`, `PoolLender`, `SinkLender`).
- A native plugin in a worker process reads its video frames from memory the host shares with that
  worker alone, read-only there: the host presents each delivered frame straight into that memory,
  so a 1080p RGBA frame is not copied on its way to the plugin. Where that memory cannot be made
  or mapped, the run goes through the worker's pipe and the host writes one diagnostic. On the
  shared path a plugin that writes into its input frame, which the ABI never allowed, fails its
  run with `PLUGIN_TRAPPED`. In Rust, `WorkerCommand::frames` (`FramePath::Shared` or
  `FramePath::Pipe`) chooses the path, and `alpha2-os` gains `SharedRegion`, `MappedRegion`,
  `write_with_descriptor` and `DescriptorReader`.
- A GPU frame writes its uniforms (each source's conversion, the graph's passes and the YUV or
  NV12 pack) into one buffer with one queue write, where each conversion and the pack had a buffer
  and a write of their own.
- When the cap at a quarter of the GPU memory budget lowers a texture budget the caller set (an
  export's or a preview's, not only the start-up default), `RenderDiagnostics::degradations`
  reports `CapabilityDiagnostic::TextureBudgetReduced`, and `alpha2-host` prints the requested and
  applied budgets once per change.
- The renderer keeps bind groups by what they bind and reuses them on later frames while every
  texture, upload and uniform arena they bind is its own; they leave with those resources or after
  64 frames unused. Uniform blocks are bound with dynamic offsets. A warm frame of an unchanged
  graph creates no bind group. `RenderDiagnostics::bind_groups` (`BindGroupStats`) counts created,
  reused and kept bind groups; the browser and host diagnostics report them as `bindGroups`, and
  export metrics as `bindGroupsCreated` and `bindGroupsReused`.
- Every sampling pass binds one bilinear, edge-clamped sampler in a bind group of its own
  (`@group(1) @binding(0)`), made once per renderer and per `SurfacePresenter`, so the bind groups
  made per pass hold no sampler (wgpu's D3D12 backend creates a buffer for each group that does).
  The WGSL the runtime effect wrapper generates declares `source_sampler` there and renumbers group
  0: parameters at 2, the runtime block at 3, resources from 4, named inputs from 20. Effect bodies
  name these, not numbers, and are unaffected.
- iOS: hardware-decoded frames stay on the GPU. The renderer samples `VideoToolbox` pixel buffers
  as Metal textures, as Android imports decoder buffers, in exports, stills and the `Player`; the
  export report's `surfaceFrames` counts them. A pixel buffer the GPU refuses is copied through
  memory instead, once reported as a diagnostic and counted as `surfaceFallbacks`.
- iOS: an export renders each frame straight into the H.264 or HEVC encoder's pixel buffer
  instead of reading it back; the report's `framesRenderedInPlace` counts them.
  `VideoFrameMode.cpu` turns both off.

### Removed

- **Breaking:** `PluginExtractor::is_native`; `PluginExtractor::calls_are_bounded` says whether its
  calls end at the policy's call deadline.
- **Breaking:** `alpha2-render`'s `SdrOutputTransfer` and `encode_linear_rgb`. Nothing outside
  tests called them, and the export path never applied either curve: it writes the working
  space's sRGB-coded values and tags them BT.709.
- **Breaking:** the motion blur subframe count, which no pass read. Removed from Rust:
  `QualityProfile::motion_blur_subframes` and `MAX_MOTION_BLUR_SUBFRAMES`,
  `RenderQualityControls::motion_blur_subframes`, `RenderPlan::temporal_offsets`, and the
  `motion_blur_subframes` fields of `RenderDiagnostics` and `BenchmarkMetadata`; the browser
  diagnostics drop `motionBlurSubframes`. `set_quality_controls` (on `Renderer` and in
  `RenderControls`) takes only the filter sample budget, so a quality change drops kept results
  and moves the content epoch only when that budget changes. The plan no longer depends on
  quality: `RenderPlan::filter_sample_limit` and `RenderGraph::compile_with_quality` are removed,
  and `RenderGraph::compile` is the one way to compile. Graph cache keys change value.

### Fixed

- A wait on a split frame's readback waits for each of its submissions in turn under one deadline,
  so the completions it sees are stamped as they happen and the clock times each submission
  exactly, where it waited on the last one and saw the others complete together.
- A GPU frame whose own textures need more than the GPU memory budget the adapter reports fails
  before it draws with the new `RenderError::FrameExceedsGpuMemory`, classed `OUT_OF_MEMORY`,
  instead of evicting idle textures it could not do without; the quarter-of-the-budget cap bounds
  only idle textures no recent frame used. An export that runs out of GPU memory at the smallest
  in-flight profile now moves to the CPU renderer when the client allows it, where it stopped;
  other memory failures (`resource` other than `gpu`) still stop there. In Rust,
  `export_policy::AttemptFailure` gains `resource` (`MemoryResource`).
- Layer composites, vector scenes, source conversions and packs get pass rates of their own, as
  effect passes did: a planned frame pilots each kind it draws past the planning threshold once per
  device and frame size, and plans it at what the pilot measured when that is slower than the
  device. Pilots now draw before the frame's encoder opens, so their scratch textures are no longer
  held beside the frame's until it is submitted.
- A frame that runs over its prediction raises the device rate only by what its work planned at
  the device rate took; work planned at its own measured rate no longer moves the device rate.
- A pass predicted at more than 64 submission budgets is no longer drawn in 64 bands each over the
  budget: past 64 bands it is cut across as well, into up to 16 tiles a band of at least a 2x2
  quad. A frame is at most 128 submissions: one predicted past 96 budgets, at the rates its
  passes measured, is cut into longer submissions, spread over the rest of the frame and counted in
  `overBudget`, so a frame cut finely under a short watchdog no longer outruns a backend's limit on
  outstanding command buffers (Metal refused the 4097th and the export failed as a hung device).
- A vector scene is charged for the tiles each fill covers and its paint, the layers it composites
  and its final encode, instead of a fixed charge whatever it draws, and each of its draws is a
  placed pass: a scene of many fills is cut between them (continuing with a load, not a clear) and
  a fill predicted past the submission budget is drawn in scissored bands with the same pixels.
- A layer composite is no longer one submission however many layers it draws: each batch of layers
  is a placed pass, charged for the pixels it draws and the filter samples each layer takes there,
  and a batch predicted past the submission budget is drawn in scissored bands with the same
  pixels.
- A GPU frame's source conversions (charged by the output pixels and the samples their filter
  takes), its YUV or NV12 pack and its texel copy are charged to its plan and count toward the
  planning threshold: a frame that only converts large sources is now planned, and a conversion
  or pack predicted past the submission budget is cut into bands like an effect pass.
- A pass that writes more uniform data than its frame reserved fails that frame with the new
  `RenderError::UniformArenaOverrun`, coded `INTERNAL` (a new engine code, class `DEFECT`),
  instead of panicking the rendering thread. A frame also resolves each effect's registration once,
  so another thread registering an effect while a frame encodes can no longer cause one.
- Each submission of a split frame names the effects encoded into its own command buffers in loss
  reports; the frame's first submission named every effect of the frame and the others none.
- A GPU loss after a heavy frame split into short submissions is reported `GPU_DEVICE_LOST` and
  retried, where it was reported `GPU_DEVICE_HUNG` and not retried on the GPU. Completions one wait
  sees together now implicate the export only when their total also ran more than twice its
  predicted time; a loss that recurs at the same frame still stops as hung.
- The renderer's submission clock forgets only submissions that completed. A loss again names a
  running submission however many were queued behind it, a browser's calibration and pilot draws
  are read however many submissions the frame behind them makes, and the oldest submission kept
  no longer counts its wait behind a forgotten one as GPU time.
- A GPU-resident export of a clip whose container and coded stream declare different colors no
  longer fails with "a decoded picture is ..., not the output's ...". The YUV transcode is planned
  from the color the stream itself declares (the H.264 or HEVC VUI), and a picture that still
  differs from the output is rendered instead of failing the export.
- A packet copy (`strategy` `prefer-copy` or `require-copy`) also compares the color the H.264 or
  HEVC stream itself declares with the output's, and no longer copies a stream whose VUI contradicts
  its container's `colr` box: such a copy kept the stream's own tags under a BT.709 container.
- Exports through the readback path carry their color in the coded stream as well as in the
  container: H.264, HEVC and AV1 packets pass through FFmpeg's metadata bitstream filter, as on the
  GPU-resident path, so encoders that write no color description (Media Foundation's H.264 on
  Windows) are tagged too, and frames reach the encoders tagged, so ProRes frame headers say BT.709
  instead of unspecified.
- Exports whose encoder keeps a frame after taking it (ProRes) no longer allocate, zero and fill a
  new encoder frame with the previous picture for every output frame; the frame pool grows to the
  encoder's delay instead, and `encoderFramesAllocated` counts every frame it allocated.
- The renderer keeps, per texture size and format, as many idle intermediate textures as the
  last frames had in use at once, whatever the texture budget; the budget now bounds only idle
  textures no recent frame used. Exports whose frames outgrow the budget (7680x4320 and larger
  under the default export quality, or many stacked clips) no longer destroy and recreate textures
  every frame, and no longer hold a destroyed texture beside its replacement until the frame is
  submitted.
- The CPU renderer's frame buffer pool follows the same rule: per buffer length it keeps as many
  buffers as the last frames took at once, so a 7680x4320 export no longer frees and allocates a
  frame buffer every frame.
- A GPU watchdog under 8 ms (`ALPHA2_GPU_WATCHDOG_MS`) no longer rounds the submission budget down
  to 0 ms, which cut every planned pass into its most pieces; `alpha2_gpu::submission_budget_ms`
  returns an `f64`.
- The `directional` transition no longer blends frame-edge pixels on the axis it does not move
  along with the opposite edge on devices whose interpolation rounds inward: it finds its seam by
  distance, as `directional-easing` and `directional-scaled` do.
- The Python client's params check words an `enum` or `const` refusal as `schemaProblem` does.
- macOS: the Metal interop helpers drain an autorelease pool, so the Objective-C objects they
  autoreleased no longer leak on the host's long-lived worker threads.
- The native client treats a 404 to an asset upload or a render request as a job the service lost,
  so the next attempt allocates and uploads it again instead of failing three times, and no longer
  retries an upload or a project the service refuses as too large (413): the export fails at once
  with `RESOURCE_LIMIT` and the service's `limitBytes` in `diagnostics`. Its job failures are
  `ExportFailureError`s with the service's message.
- `bake` of a linear source-anchored data set read through a clip no longer stops the motion at
  the clip's last sample: the baked keys follow the live value toward the next sample up to the
  clip's end, at loop pass boundaries, and over the frames a reversed pass holds.

## [0.6.2] - 2026-11-20

### Fixed

- The GPU planner learns its device rate only from frames it measured: a frame counts when its
  start is known (the queue was idle at its first submit, or the submission before it completed
  inside a wait), so frames whose completions arrived together no longer measure zero and lower
  the rate. Effects with scattered reads ran 4 to 190 times past their prediction and
  past the GPU watchdog on several device classes; the first planned frame that draws an effect
  pass heavy enough to be planned alone now draws one band of it first and plans the pass at the
  rate it measured when that is slower than the device rate.
- A pilot draws the rows predicted at 4 ms at the device rate, at least a sixty-fourth and at most
  a quarter of the frame, so a pilot of a small pass on a phone GPU no longer measures mostly
  submit latency and cuts the pass in two, and a pilot of a pass predicted at seconds no longer
  reaches the watchdog itself. A failed pilot is not drawn again on every planned frame.
- Calibration keeps the fastest of three waited draws, and a draw that confirms the old
  calibration keeps the rate learned since, so a 4K export of built-in effects is no longer cut
  into twice the submissions it needs.
- A browser keeps its pilot and calibration draws in the submission clock (256 entries instead of
  32), so a frame cut into many submissions no longer pushes them out before they are read.
- The Python client's error for a host that did not start in time keeps what the host wrote to
  standard output before it failed.
- `wasmtime` 50.0.3 for RUSTSEC-2026-0566 to RUSTSEC-2026-0572.

## [0.6.1] - 2026-11-18

### Fixed

- The Windows `alpha2-host` wheel leaves out the debug symbols (`.pdb`), which stay in the release
  archive, so it fits PyPI's file size limit. The `alpha2` 0.6.0 wheels never reached PyPI, so
  0.6.1 is the first release there with the 0.6.0 changes.

## [0.6.0] - 2026-11-18

### Added

- Native mobile targets, as a preview: the `alpha2-mobile` crate with a uniffi API for iOS and
  Android apps, and the scripts that build an Android library with Kotlin bindings and a Swift
  package over a static XCFramework. No Android library or Swift package is published with 0.6.0.
- Mobile export and preview over platform codecs (MediaCodec, VideoToolbox, AudioToolbox).
  Hardware-decoded frames stay on the GPU on Android; iOS copies decoded and encoded frames through
  memory. Apps read the library's diagnostics through a listener (the system log under `alpha2`
  on Android by default), and a decoder or encoder session the system takes away in the background
  is replaced. Known limits: the player always draws on a GPU device that presents to its window
  (`RendererMode` governs exports and stills), `conform` reports only whether each source's file
  opens and ignores `purpose`, Android codecs are opened by MIME type or a fixed component name,
  without `MediaCodecList` discovery, and Android decodes 10-bit video (H.264, HEVC, VP9, AV1)
  only from Android 13 on. A forced keyframe lands on its frame on Android, so a repeated export is
  byte-identical.
- `alpha2-container`: MP4/MOV, Matroska/WebM, WAV, MP3, ADTS, FLAC and Ogg demuxers, and MP4 and
  Matroska/WebM muxers, with FFmpeg packet parity and memory and work bounded per file.
- `alpha2-host-core`: the policies, audio timelines, cursor rules, providers, plugin runtime,
  request parsing and protocol frames every native host shares, and the FFmpeg-free decode, export
  and still pipeline (PNG, JPEG and WebP with Exif orientation) the mobile hosts run.
- Compose templates that bind typed parameters into plain specs, with a data schema, lint and `$if`
  on any value. The title, card, lower third, logo, reframe and comparison grid nodes are now
  first-party templates under their old names, beside new circle and wipe reveals.
- Compose nodes: `box` layout, `shape`, `group`, `matte` and `mask`; animated values (constant,
  ramp, keys); theme lengths and colors.
- Text fits its font size to its box and clamps lines with an ellipsis.
- Compose everywhere: `alpha2/compose` in the browser (with its wasm module `alpha2/compose-wasm`),
  a `compose` operation in `serve`, and compose on mobile behind a default `compose` feature.
- `python -m alpha2 mcp`: an MCP server in the Python package that lists, binds, checks and renders
  templates and specs. It reads and writes only under its roots (the working directory or each
  `--root`), and `--read-only`, `--max-seconds` and `--max-pixels` bound what a call may do.
- The compose schema lists every built-in effect with its parameter types and ranges. Schemas carry
  their alpha2.sh ids, and a core compose schema leaves out engine nodes.
- `serve` reports its state: `ready`, or `draining` once a new process would serve better (memory,
  memory growth, requests served, open handles, a lost device or encoder path, a caught panic, idle
  time), with soft limits set by `serve` flags. Requests it did not start are answered
  `HOST_RETIRING`, and a `status` operation reports the state at once. A request that stays in one
  step for three times the stall limit is answered with that step's code and the host retires.
- `@alpha2-sh/node` and the Python client keep their hosts between requests, up to `concurrency`,
  one request at a time each, in the order requests were made, and replace a host that drains or
  exits. Hosts are kept apart by the environment they start with, and a host of another release is
  refused at once with `HOST_VERSION_MISMATCH`. `Alpha2NodeClient.close()` and `HostClient.close()`
  end them; idle hosts keep no Node or Python process alive. The MCP server reuses hosts across tool
  calls.
- A `still` without an `output` returns its PNG in the response instead of a file.
- `serve` runs up to `--max-running` requests at once on its one GPU device, 1 by default. With a
  higher count, requests share the device: budgets and codec threads are not divided, and an
  export's GPU counters cover the requests that ran with it.
- Data sets in the project: `points`, `scalars`, `similarity`, `words` and `intervals`, anchored to
  a source or the timeline. Animated values can follow a data set, a clip can take a similarity
  correction from one, and a caption track can take its cues from words. A data set with times past
  its source's recorded duration loads, and `lint()` reports it as stale.
- Extractors: code outside the engine is supplied a range's frames or audio and returns data sets.
  The host has an `extract` operation (`client.extract` in Node, `HostClient.extract` in Python),
  the browser has `runExtractor` in `alpha2/extract`, and mobile apps have `Alpha2.extract`.
- Extractor plugins under the `alpha2-plugin/1` ABI, as wasm or native artifacts pinned by SHA-256
  in a manifest. The browser loads the wasm artifact with `loadPlugin` from `alpha2/plugins`, and
  mobile apps load bundled ones when the library is built with its `plugins` feature. The host
  fetches them into a private, bounded cache and runs them under a policy its operator sets at
  start: `--plugins off|wasm|native` (default `wasm`), `--plugin-origins` and `--plugin-root`,
  refused with `PLUGIN_REFUSED`; the clients take a `plugins` option for these flags. A wasm plugin
  has one memory of at most 2 GiB, and in the host cancel and the call deadline reach inside its
  calls. The SDK, the pack tool and a first-party silence plugin live in `plugins/`; no release
  contains a plugin.
- Edit operations `remove_ranges`, `split_at` and `bake`, with a report of what moved and of each
  new clip with the clip it was cut from (`created`: `{id, from}`): an `edit` host operation
  (`client.edit` in Node), `alpha2.edit.apply` in Python, `applyEdit` in `alpha2/apply-edit` and
  `applyEdit` on mobile. Kept moments render as before, including track and master automation,
  timeline-anchored data and transitions with their keyed parameters. A cut that cannot be applied
  exactly is refused (`matte_source`, `read_through`, `in_transition`, `in_fade`), as is a result
  past a limit (`too_many_clips`, `too_many_cues`), or, in `split_at`, left out and listed in
  `report.skipped`, and `bake` clamps each value to its property's range. Known limits: parts of a
  reversed clip whose edges are off the frame grid, and sound at a loop wrap a cut turns into a part
  boundary, are not exact.
- Conform reports data sets made from an original that has since changed.
- `@alpha2-sh/editor` edits data: `data.put` and `data.remove` commands (removal refused while
  anything reads the set), `dataValue` and `isDataBound`, `editProject` and `applyEdit` to commit an
  edit operation's result as one undo step, and `extractionProject` and `applyExtraction` to commit
  an extraction's data sets. Both refuse a result computed from a document that has since changed
  in what they read. The browser runtime runs edits and extractions itself (`applyEdit`,
  `extract`). Undo steps can carry a label (`undoLabel`, `redoLabel`). Clips may share a
  composition; an effect command on one of them copies it first.
- `dataReferences` in `alpha2/project` lists every place that reads a data set.
- An export result's `performance` splits the render time into set-up (encoder probe and open,
  loudness), the first frame and the finish, and reports `steadyFps`. Progress reports carry
  `restarted` on the first report after an export started over.
- `alpha2 features` lists the optional features the `alpha2` binary was built with.
- `SECURITY.md` and `docs/security.md`: how to report a vulnerability, and what the engine bounds
  when it reads untrusted projects, media, fonts, extension sources and plugins.

### Changed

- Host protocol version 2: every message is a length-prefixed frame, a JSON header and binary
  attachments, instead of a JSON line. `serve` owns standard output: it writes a magic before its
  first frame, and anything else the process prints goes to standard error. Headers are UTF-8, and
  an answer whose header would pass 256 MiB is answered `RESOURCE_LIMIT`.
- Every host request refuses a field it does not know with `INVALID_REQUEST` naming the field.
- Both clients send request paths absolute, resolving a relative one against the working directory
  at the time of the call.
- `conform`'s `purpose` takes the conform report's spelling (`export_original` and so on) on the
  wire and on the command line; a compose `compile` answer's `loudness` is the object `export`
  takes, whose `truePeakCeilingDbtp` defaults to -1 dBTP.
- A new failure class `DEFECT` for an engine fault (a caught panic, a wasm trap), retried once on a
  fresh host or worker. A host whose request panicked answers it `INTERNAL` and drains.
- Native sources decode only with a fixed list of 48 FFmpeg decoders (the documented codecs and
  mainstream production codecs, reported by `capabilities`); `--allow-every-decoder` lifts the list
  for the process.
- Project documents bound their sequences while they are parsed (the schema states every limit as
  `maxItems`), and layout and text values are bounded in magnitude, not only finite. New limits:
  100,000 keyframes per animated value, 10,000 effect resources, 65,536 passes per looping clip and
  canvas-space follows at most 8 links deep.
- An export whose range shows a composition that cannot draw fails before its first frame.
- The Python package no longer installs an `alpha2` command, which shared its name with the native
  archive's media program; run `python -m alpha2 <command>` instead.
- The published crates require their alpha2 siblings at exactly their own version (`=x.y.z`).
- Compose facts say whether a video has sound (`has_audio`) when a spec plays it unmuted; facts
  without it compiled the video silently.
- Editor ripple edits that reach every track cut or open timeline-anchored data sets, track and
  master automation and markers as the engine's `remove_ranges` does.
- Built-in effects and transitions are validated against their published definitions. Sharpen and
  film grain are sized in project pixels, so a preview at a lower scale matches the export.
- Mattes and masks spread over transitions that commute with coverage, such as wipes.
- The CPU renderer presents portrait and downscaled video and RGBA stills about five times faster,
  and HDR, non-BT.709 and alpha-plane sources through tabled curves (pictures move by under 0.05 of
  a half-float step of the brightest channel).
- Builds link the pinned FFmpeg ahead of system library directories. A bundled archive's FFmpeg
  libraries may be replaced only by a build of the same 8.1.x series and configuration, and
  hardware interop is off when the loaded libavutil is another minor release.
- An editor import refused because this browser decodes none of a video is `unsupported_media`, as
  an HDR import or an export refused for the same reason is, and its `cause` is a
  `DecodeUnavailableError` (`DECODE_UNAVAILABLE`, with the track's `facts`); it was
  `unreadable_media` with the browser's error.

### Fixed

- Decoding video or images whose pixels are 8-bit 4:2:0 with alpha (VP9 with alpha in WebM or
  Matroska, lossy WebP with alpha) wrote up to 60 bytes past a heap buffer on x86-64 at any width
  that is not a multiple of 16, or left the rightmost 1 to 7 columns transparent; on arm64 the last
  column of an odd width stayed transparent. A host could abort with a heap-corruption message or
  crash later, or show a transparent strip at the right edge of the layer, in preview and export.
  Every earlier release is affected (0.5.0 to 0.5.3 for VP9 alpha, 0.1.0 to 0.5.3 for WebP alpha);
  hardware decode does not avoid it, because alpha sources always decode in software. This is a
  memory-safety fix and updating is the only remedy. Odd-width alpha sources change in color by
  about one code value. Encoding RGBA frames of 6 pixels or less across through `alpha2 transcode`
  or the crate's encode sinks wrote past a buffer the same way.
- Video stored as red, green and blue planes at 9 to 15 bits (for example FFV1 `gbrp10le`) is
  drawn at its full level on both renderers; it rendered almost black.
- Animated captions and titles that differ only in an animator or in their background box no
  longer draw with each other's pixels, in one frame or after an edit, in preview and export.
- The GPU composite draws a layer shown 1:1 on a canvas wider than 1920 pixels exactly, as the CPU
  renderer does, and leaves the picture below a transparent layer unchanged.
- 4:2:2 and 4:1:1 sources that declare no chroma siting (ProRes 422, DNxHD, DNxHR) read their chroma
  co-sited with even luma columns, as BT.601 and BT.709 site it; before, they read it centred over
  the luma columns it covers.
- Three or more clips that overlap on one track draw every transition between them in a defined
  order.
- A position keyframed along a curved path moves the distance its timing asks.
- Opening audio whose first packet timestamps are far apart no longer hangs, and timestamps on a
  coarse grid count as rounded only when one constant period explains them.
- A layout grid line of -32768 is refused instead of panicking the validator, and `validateProject`
  no longer throws on deeply nested objects or array holes.
- A video that loops in compose refuses a `speed` other than 1 instead of ignoring it.
- The sound of the two sides of a compose sequence join crosses over the transition; both played
  at full level over the overlap. A compose spec's `duration` is the project's length.
- A terminated host exits within the stall limit plus 5 seconds even when its request cannot stop or
  nobody reads its output.
- A 10-bit export on a host whose renderer stores 8 bits is refused with `INVALID_INPUT`, a code the
  protocol lists.
- Under a cgroup memory limit, file page cache no longer counts as used, so a container whose cache
  filled its limit no longer refuses every export; the memory watchdog keeps watching after it
  stopped an export.
- An export whose file is in place answers `ok` even when the encoder teardown afterwards fails,
  and a cancelled export stops copying its staging file.
- The render cache keeps baking after one failed write and bounds what one damaged file can cost.
- A readback whose mapping result never arrives fails with `GPU_TIMEOUT` instead of waiting forever.
- Crafted input no longer panics, hangs or exhausts memory: the browser's container readers refuse
  fields of impossible size, native hosts refuse pictures past 16384 pixels per side or 2^26 pixels
  before FFmpeg allocates them, caption import is linear and bounded per cue, SVG, PDF, Lottie and
  OpenEXR sources are charged for what drawing them costs (reference rings refused), runtime effect
  loops, `else if` chains and arrays are bounded, and fonts are checked when they are registered.
- Browser: a frame split into several GPU submissions fails when one was rejected; a lost GPU
  device or WebGL context is refused with `GPU_DEVICE_LOST` instead of drawing nothing; and an
  export cancelled while finishing is discarded.
- Editor: an export whose audio this browser cannot decode is refused instead of written silent
  (`undecodableAudio: "silence"` keeps the old result); one kept proxy that cannot be staged no
  longer blocks the whole project, waits on workers and media elements are bounded, and preview
  audio failures stay with their lane.
- H.264 levels account for macroblocks per second, not only frame size.
- Python functional `TypedDict` fields name their types as strings, so later types resolve.
- `sha256Blob` hashes in pieces sized to about 2 ms at the measured rate instead of fixed 1 MiB
  pieces, so the page stays responsive on slow machines.
- OpenEXR sources are read with exr 1.74.3, which no longer panics on damaged B44 blocks or reserves
  unbounded memory for damaged DWA data.
- Windows: an export to an output whose previous host was just killed waits up to 2 seconds for
  Windows to let go of the old partial file, instead of failing with `OUTPUT_IN_USE` or a sharing
  violation (`os error 32`).

## [0.5.3] - 2026-11-04

### Added

- LaTeX math sources: a provider source `{ format: "latex", latex, font_size }`, with optional
  `color` and `display`, typeset with a bundled STIX Two Math font. It reads no file, so it has no
  locator or fingerprint.
- PDF page sources (`format: "pdf"`, with `page` and `background`), drawn through the SVG provider.
  Decoded streams and image pixels are bounded before a page converts.
- LaTeX and PDF sources draw in the native host, in browser preview and export, and in the editor,
  where `putProviderSource` adds or edits a file-less source in one undoable step.
- PDF support ships as its own wasm module (`alpha2/extensions-pdf-wasm`,
  `alpha2_extensions_pdf_bg.wasm`), loaded only when a PDF source opens. `loadExtensions` also
  takes module URLs by name (`{ core, pdf }`); the editor takes `extensionModuleUrls`.
- `alpha2/wasm-module`: `WasmModule` loads a wasm-bindgen module once per realm and restarts it
  asynchronously.
- An extension module restarts asynchronously after a trap. Until `ready()` resolves, calls throw
  `ExtensionModuleRestartingError`.

### Changed

- **Breaking:** the minimum supported Rust version is 1.99 (was 1.88).

### Fixed

- The TypeScript project validator now checks clip audio `stream` and `channels` selections, as
  the Rust validator does.

## [0.5.2] - 2026-11-04

### Changed

- The CPU renderer reuses its band scratch and frame buffers between frames. This removes the
  slowdown that the 0.5.1 `serve` allocator arena cap added on the CPU path. The buffers are freed
  when each request ends, so an idle host holds none.

### Fixed

- At startup the host hashes its own executable in chunks. It used to read the whole file into
  memory, which raised glibc's mmap threshold for the rest of a `serve` process.

## [0.5.1] - 2026-11-03

### Added

- Clips can choose an audio stream (`stream`, counted over the file's audio streams) and up to two
  source channels (`channels`: one plays as mono, two as a stereo pair). Supported in the project
  and compose schemas and in the native and browser hosts. Conform reports each original's audio
  streams.
- Compose motion presets:
  - `enter` and `exit` (`fade`, `rise`, `slide`, `scale`) on visual nodes and containers.
  - `stagger` on stacks and grids.
  - Word or line `reveal` on text.
  - A `counter` node that counts between two numbers, with prefix, suffix, decimals and thousands
    separators.
  - Easings by CSS name.
- JS helpers `frames(rate)` (frame-exact snapping on the engine's tick grid), `linearGradient`
  and `radialGradient`. The Python package adds `frames`, `cubic_bezier`, `EASING_PRESETS`,
  `linear_gradient`, `radial_gradient`, and the `Fade`, `Rise`, `Slide`, `Scale`, `Reveal` and
  `Counter` compose builders.

### Changed

- Native builds pin FFmpeg SDK build5, which fixes Vulkan Video encoder memory leaks.
- On Linux with glibc, `serve` caps the C allocator at two arenas unless `MALLOC_ARENA_MAX` is set,
  so idle memory stays flat across mixed requests.

### Fixed

- The browser CPU renderer accepts registered runtime effects. It refuses only the effects a project
  actually draws, so a browser or editor export no longer fails just because an effect is
  registered.
- `Canonical<MergeLayer>` keeps its `input` and `blend_mode` fields. Special cases now match by
  type identity, not mutual assignability.
- Preview playback follows a smoothed audio position, so frames are no longer dropped when the
  audio clock advances in bursts.
- A long-lived host stops re-probing hardware encoders that keep failing. On Windows, each failed
  HEVC Media Foundation probe used to leak handles.
- Per-frame vector buffers are destroyed after submission, so GPU memory no longer grows over
  long renders.
- When conform refuses an audio selection, it names the clip and the reason.
- Editor: a proxy conversion that stops making progress now fails instead of hanging. The preview
  worker keeps its first message handler when its entry runs again.

## [0.5.0] - 2026-11-01

### Added

- Text: a text style's `fill` takes a color or a linear or radial gradient over the text's layout
  box. Stacked `strokes` and CSS-style `shadows` (offset, blur, color) work on captions, text
  generators and layout text.
- Text runs: a text can be a list of runs, each with `class` names and an optional spoken `time`.
- Per-character text animators: Range, Timing and Class selectors over characters, words or lines.
  They animate offset, scale, rotation, opacity, tracking, fill and stroke. Layout boxes take Range
  animators as `text_animators`.
- Caption styles:
  - Tracks hold named `styles` (style patches).
  - Each cue can name a `style` and a `speaker`, and a speaker's style applies by name.
  - WebVTT import maps voices, classes and inline timestamps to speakers, run classes and run
    times.
- Compose captions add the `bold`, `karaoke` and `pop` presets, a highlight color and per-speaker
  looks (`speakers`).
- Pitch-preserving speed changes: `preserve_pitch` on a clip time-stretches its audio instead of
  resampling it. Compose video nodes default to `true`.
- `plus_lighter` blend mode (Compositing Level 2) on the GPU and CPU renderers.
- Alpha output: with `alpha: true`, an export writes VP9 with alpha in WebM or Matroska, or ProRes
  4444 in MOV. A still with `alpha: true` is drawn without the project background.
- 10-bit output: `bitDepth: 10` for HEVC Main 10, AV1, VP9 profile 2 and ProRes. ProRes (422 HQ,
  or 4444 with alpha) is a new MOV codec. `capabilities` reports `encode.output`.
- Browser export supports alpha and 10 bits too (`videoAlpha`, `videoBitDepth`).
  `canEncodePixels` checks whether the browser really encodes them.
- VP9 sources with alpha decode with their alpha through libvpx. Hardware decode is refused for
  them, and conform reports when alpha is dropped.
- GPU-resident HEVC encode on Linux through Vulkan Video.
- Host protocol:
  - The host writes a `ready` line on start.
  - An in-band `cancel` operation stops or pre-cancels a request by id.
  - The host exits when the process that started it dies.
  - New error codes: `GPU_DEVICE_HUNG`, `ENCODER_BUSY` (with `retryAfterMs`) and
    `OUTPUT_PUBLISH_FAILED`.
- Node and Python clients:
  - A start timeout fails with `HOST_START_TIMEOUT` (`hostStartTimeoutMs` / `host_start_timeout`,
    30 s by default).
  - New typed refusals: `HOST_QUARANTINED` (macOS quarantine), `HOST_BLOCKED` (Windows App
    Control) and `HOST_OOM_KILLED` (Linux OOM killer).
- GPU adapter policy: `ALPHA2_GPU_ADAPTER` takes `auto`, `performance`, an index or a name.
  - `auto` (the default on Linux and macOS) prefers adapters that encode on the GPU.
  - `capabilities` reports the choice and every candidate as `adapters`.
- Memory:
  - `capabilities` reports the device memory budget (`gpu.memory.budgetBytes`), and idle texture
    pools are held to a quarter of it.
  - An export whose smallest working set exceeds available machine memory fails up front with
    `RESOURCE_LIMIT`.
  - On Linux, exports are also stopped when they near the cgroup memory limit.
- Export results report:
  - Each encoder fallback, classified as `absent`, `busy`, `unsuitable` or `unknown`.
  - The audio encoder used.
  - A restart on the readback path when the GPU-resident encoder rejects a frame
    (`gpuOutputPathFallback`).
- Browser GPU recovery (`alpha2/gpu-recovery`):
  - After a first external GPU loss, the GPU is tried again.
  - Recovery moves to the CPU renderer when the loss came from the page's own work or the browser
    withdrew GPU access.
  - `Alpha2Player` and the React component can swap in a new canvas (`replaceSurface`).
- `alpha2/renderer-choice` (`createRenderer`). `"auto"` now draws on a hardware GPU, else on the
  CPU renderer. `createForCanvas` takes `{ softwareAdapter: "refuse" }`.
- The renderer splits GPU work into submissions sized under the GPU watchdog, based on per-effect
  cost estimates.
- New `alpha2` subpath exports:
  - `export-metrics`: encoder latency and AAC priming probes.
  - `worker-error`: errors that keep their codes across a worker boundary.
  - `abort`: AbortSignal helpers.
  - `active-clock`: timeouts that ignore time a page spends frozen or asleep.
- Browser media:
  - Typed refusals `DECODE_UNAVAILABLE` and `PLANAR_DECODE_UNAVAILABLE` for tracks this browser
    cannot decode into readable frames, such as some HDR.
  - The editor can preview such video degraded (`hdrWithoutPlanes`).
  - Trial audio decodes at import, and retried frame readbacks.
- Installers check the downloaded archive against SHA-256 pins shipped in the npm package and the
  wheel. Results report `verifiedBy` / `verified_by`.
- Release archives and wheels have GitHub build provenance attestations.
- Installers honour `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`. The Python client verifies TLS with
  the system store (`truststore`), or with `certifi` on Linux systems without one.

### Changed

- **Breaking:** text style `color` is now `fill`, and `outline` is now `strokes` (a list), in
  project and compose schemas.
- **Breaking:** `@alpha2-sh/node` requires Node.js 22.21 or later (24.5 or later on Node 24). It
  previously required Node.js 20.
- **Breaking:** the browser packages require Safari 26 or later (was 16.4).
- **Breaking:** Python requires 3.11.4 or later.
- **Breaking:** the `Alpha2Player` constructor takes an options object (`{ onRefill,
  replaceSurface }`) instead of a refill callback.
- **Breaking:** in the Rust facade, `GpuContext::request_high_performance` is replaced by
  `GpuContext::request_product` (one product adapter policy for every OS).
- **Breaking:** partial and kept outputs are named `<stem>.a2partial.<ext>` and
  `<stem>.a2kept.<ext>`. Partial files were previously `<stem>.alpha2-partial.<ext>`.
- **Breaking:** cancelling from `@alpha2-sh/node` or Python now sends an in-band `cancel` line
  instead of a signal (a 5 s grace period, then the host is ended). On Windows, cancel no longer
  leaves a partial file.
- Without `overwrite`, an output is moved into place by a single rename that never replaces a file.
  - A finished render that cannot be moved into place is kept beside the output, and its path is
    reported, never deleted.
  - Outputs on folders that only write files in order (FUSE mounts without a cache) are staged in
    the temporary directory.
  - On Windows, an output held open by another program is waited for, up to 10 s.
- The default video decode is `auto` on macOS (was `software`). Linux stays `auto`, Windows stays
  `software`.
- Windows release archives ship DXC, and the host compiles its DX12 shaders with it instead of FXC.
  The host refuses to start without DXC; a source build points `ALPHA2_DXC_PATH` at it.
- Host protocol output is ASCII: non-ASCII characters in strings are `\uXXXX` escapes.
- Project, effect and `.cube` files may be UTF-16 with a byte order mark. A legacy code page fails
  with a message naming the file and the first bad byte.
- Decoder session estimates count 10-bit streams at twice the size of 8-bit ones. A session too
  large for the budget runs with fewer decoder threads.
- Linux installers refuse musl systems and glibc older than 2.35 before downloading. On macOS,
  an x64 Node or Python under Rosetta installs the arm64 host.
- On macOS, OpenH264 is found only at Homebrew and MacPorts absolute paths, never in the working
  directory.

### Removed

- **Breaking:** `thin` release archives (host linked against a system FFmpeg 8) and the
  installers' `--thin` option / `kind` argument. To use a system FFmpeg, build the host from source
  (`cargo install alpha2-host`).

### Fixed

- Windows D3D12VA encode copy targets are created in zeroed memory, so hardware-encoded exports no
  longer pick up stale picture data.
- Encoding on single-CPU hosts no longer stalls for about 250 ms on every frame handed to the
  encoder.
- A D3D12VA export whose GPU-resident encoder rejects a frame restarts on the readback path instead
  of failing.
- Still outputs that differ only by Unicode normalization or letter case are refused as one file.
- Conform's `offline` message names the path it looked up.
- The editor copies the main-thread preview frame before presenting it.

## [0.4.6] - 2026-10-29

### Added

- Host protocol `still` operation: renders 1 to 256 frames of a project to 8-bit RGBA PNG files,
  each the frame an export draws at that time, decoding once per request; optional `size`.
- `@alpha2-sh/node`: `still()` and `stills()` (client methods and module functions) for PNG frames.
- Python: `alpha2.still()` and `alpha2.stills()`, and `python -m alpha2 still project.json out.png
  --at SECONDS`.
- Opt-in `overwrite` for exports and stills (`--overwrite` on `alpha2-host export`, `overwrite`
  in the protocol, Node and Python): replaces an existing regular file only once the output is
  whole.
- Export results report `output`, the absolute path of the file written.
- Text styles, text generators and layout boxes take `font_weight` (1 to 1000, matched as CSS
  Fonts 4 matches `font-weight`, variable fonts drawn at the weight) and `letter_spacing` (CSS
  `letter-spacing` in font sizes, -0.5 to 1; cursive scripts take none).
- Hosts register every face of a font collection (`.ttc`); `addFontFile` on the wasm text
  measurer and `WasmTextRasterizer` does the same in the browser.
- `measureLayout` reports each text node's first and last baselines (`baselines`).
- New crate `alpha2-layout`: text and layout placement measured without a GPU.
- Python authoring helpers: `constant`, `key`, `keyframes`, `point_key`, `point_keyframes`,
  `lift`, `visual()`, `effect()` and `alpha2.fx` for typed effect parameters, `alpha2.layout`
  (the `alpha2/layout` builder: `box`, `text`, `shape`) and `alpha2.shapes`.
- Python `alpha2.TextMeasurer(fonts)`: measures text and layout generators with the engine's
  placement code, without a GPU or a host.
- Python `alpha2.lint_project()`, and typed `ExportResult` and `StillResult`.
- Project lint (`lintProject`, `Project::lint`) also reports unreached keyframes of composition
  node settings (composition time) and of shapes and layout generators (picture time).
- Native exports size the number of open video decoder sessions to the export and a memory
  budget (`memory.decoderSessionBytes`, `ALPHA2_DECODER_SESSION_BYTES`, `ALPHA2_DECODER_SESSIONS`);
  when sessions run short, videos take turns instead of failing. Results report
  `performance.decoderSessions`, `decoderSessionLimit`, `decoderSessionPeak` and
  `decoderSessionReopens`, plus a `decoderSessionsShort` decode diagnostic.
- `@alpha2-sh/editor`: `videoConversion` (`engine` or `browser`) on the bridge and per export,
  choosing who converts decoded SDR frames; the export report says which ran.

### Changed

- **Breaking:** the export result field `videoOutputPath` is renamed `videoPipeline` (`readback`,
  `gpu-resident` or `packet-copy`), in the host protocol, Node types and metrics files.
- **Breaking:** text generator and caption `font_size` is a fraction of the canvas's shorter side
  instead of its height, like every other length; portrait canvases render text differently.
- **Breaking:** the Gaussian blur `radius` (and glow, unsharp mask and the other built-ins sized in
  output heights) is a fraction of the shorter side; portrait output changes. Compose's `blur`
  now matches its documentation on portrait canvases.
- Text lines center each line's em box in the line (CSS half-leading), so text with
  `line_height` above 1 sits lower than before.
- Every field of a clip's `visual` is optional and defaults to centered, unscaled, unrotated and
  opaque; `canonicalProject` fills in the defaults.
- An export or still whose output is the same file as one of its inputs (asset, proxy, frame,
  resource, effect asset or font, hard links included) is refused with `INVALID_REQUEST`.
- Hardware decode sessions open with two FFmpeg workers, making exports of many short cuts from
  many sources markedly faster.
- `@alpha2-sh/editor` imports stage up to four files of one import at once and hash each file
  while it is probed, so large imports finish sooner.

### Fixed

- Browser exports with AAC audio compensate for the encoder's priming delay, so audio is no longer
  offset, and encode AAC-LC at every sample rate (no HE-AAC at 24 kHz and below).
- Browser exports no longer fail on opaque hardware frames (such as HDR) that the engine must
  convert: those frames are decoded again in software.
- `@alpha2-sh/editor` imports videos that WebCodecs decodes even when the browser's `<video>`
  element cannot play them, refuses those WebCodecs cannot decode, and bounds and cancels their
  thumbnail decode.

## [0.4.5] - 2026-10-28

### Added

- 51 new built-in effects (62 in all) across the Color, Keying, Blur & Sharpen, Stylize and
  Distort groups, among them levels, lift/gamma/gain, luma key, spill suppress, directional
  and radial blur, lens blur, tilt-shift, glitch, CRT, VHS, emboss, edge detect, oil paint, swirl,
  ripple, lens distortion, kaleidoscope and tile. Each also runs on the CPU renderer.
- 92 new built-in transitions (122 in all), including ports of further gl-transitions and new
  cover, uncover, shape wipe, gradient wipe, zoom blur, whip pan, glitch and page peel
  transitions; the catalog gains Shapes, 3D, Zoom & Blur and Glitch groups.
- The `pixelate` effect takes a `shape` parameter (`square` or `hexagon`).

### Changed

- **Breaking:** Rust `Renderer::register_builtins` is synchronous; built-in effects and
  transitions are compiled the first time a frame draws them (or `warmup` names them), so start-up
  no longer compiles every shader.

### Fixed

- Windows: a hang between closing one Media Foundation encoder (such as `h264_mf`) and opening
  another; opens and closes of Media Foundation encoders are now serialized.

## [0.4.4] - 2026-10-27

### Added

- CPU renderer: `alpha2-host` renders without a GPU, drawing the same render graph pass for pass
  with byte-identical output on every machine and thread count. Chosen with `--renderer
  auto|gpu|cpu` or `ALPHA2_RENDERER`; threads with `ALPHA2_RENDER_THREADS`.
- `renderer` option in `@alpha2-sh/node` and the Python client (with `video_decode` in Python);
  results and capabilities report `renderer`, `rendererReason`, `rendererThreads` and
  `cpuRenderMs`, and capabilities list `renderer.gpu`, `renderer.cpu` and `effects.runtime`.
- Browser CPU fallback: `WebEffectRegistry.createCpu(canvas)` and `renderer: "auto" | "gpu" |
  "cpu"` on `createWasmRenderWorkerHost`, used when neither WebGPU nor WebGL2 is available;
  `WorkerRenderBackend.rendererChoice` and `detectBrowserCapabilities().renderer` say which is in
  use.
- Software H.264 through Cisco's OpenH264 2.7.0, downloaded only on request with
  `npx @alpha2-sh/node install --openh264`, `python -m alpha2 install --openh264`,
  `installOpenH264()` or `alpha2.install_openh264()`; pinned with `--video-encoder openh264`,
  configurable with `ALPHA2_OPENH264_LIBRARY`, `ALPHA2_OPENH264=0` and a download mirror variable.
- NVENC H.264, HEVC and AV1 encoding on Linux and Windows NVIDIA GPUs with an encoder, offered only
  after a test encode succeeds on the machine.
- Capabilities report `encode.h264` (`available`, `gpu-only` or `unavailable`, with `reason` and
  `remedy`) and `encode.openh264`; exports that used OpenH264 report `videoEncoderLibrary`.
- Browser H.264 exports fall back from High to Main and Constrained Baseline profiles when the
  browser's encoder refuses High; the editor export report includes `videoCodecString`,
  `videoCodecProfile` and `videoEncoderFallbacks`.
- `alpha2/mediabunny`: `videoEncoderProfiles()` and the `AvcProfile`, `VideoEncoderProfile`,
  `VideoEncoderFallback` and `VideoTrackEncoding` types.

### Changed

- **Breaking:** `canEncodeVideoTrack` in `alpha2/mediabunny` resolves to a `VideoTrackEncoding` or
  `null` instead of a boolean.
- `alpha2-host` in `auto` mode never uses a software GPU adapter (lavapipe, llvmpipe, WARP,
  SwiftShader): a machine without a hardware GPU renders on the CPU renderer instead, and
  `GPU_INIT_FAILED` is raised only with `renderer: "gpu"`.
- An export with no usable H.264 encoder fails with a message naming why and how to fix it.
- The bundled FFmpeg runtime moves to the 8.1.3 build that enables NVENC; Linux and Windows
  archives carry the nv-codec-headers notice, and the npm package ships `THIRD_PARTY_NOTICES.md`.

## [0.4.3] - 2026-10-26

### Added

- New crate `alpha2-compose`: compiles compose specs (sequences, stacks, grids, media, text,
  captions, layouts, audio, and components such as slideshows, title cards, lower thirds, end
  cards, comparison grids, reframes, logos and music beds) into ordinary project documents.
- `schema/compose.v1.schema.json`, the JSON Schema of the compose spec.
- Python `alpha2.compose`: `Video`, node and component constructors, `clean-dark` and
  `clean-light` themes or custom ones, compile with media facts gathered through the host's
  `conform` (no GPU) or given as `facts=`; errors raise `alpha2.Alpha2ComposeError` with a path.
- Python `export` accepts a compiled compose result and uses its assets, fonts and loudness.
- `ProjectBuilder.assets()` in Python and in `alpha2/builder`: each media source's id mapped to
  its locator, ready to pass as an export's `assets`.

## [0.4.2] - 2026-10-26

### Added

- Python package `alpha2` (Python 3.11 or later): `ProjectBuilder`, in-process project validation
  with the engine's own validator, generated `alpha2.types`, and `HostClient` with `export`,
  `conform` and `capabilities`, cancellation, progress callbacks and classified errors.
- `alpha2-host` platform wheels for Linux x86_64 and aarch64, macOS arm64 and Windows x64,
  installed with `pip install alpha2`.
- `python -m alpha2` (and the `alpha2` command): `install` (into the cache shared with
  `@alpha2-sh/node`), `export` and `capabilities`.
- `ExportOrigin` in `alpha2/export-failure` gains `python`.

## [0.4.1] - 2026-10-25

### Added

- `npx @alpha2-sh/node install` (`--thin`, `--force`) and `installHost()`: download the
  `alpha2-host` archive of the package's version, verify it against the release checksums and
  unpack it into a shared cache (`ALPHA2_HOST_CACHE_DIR`, mirror via `ALPHA2_HOST_DOWNLOAD_URL`).
- `@alpha2-sh/node` finds the cached host automatically (new `cacheDirectory` option), and exports
  `hostCacheDirectory`, `hostTarget`, `HOST_DOWNLOAD_URL` and `Alpha2HostInstallError`.

## [0.4.0] - 2026-10-25

### Added

- Layout generators: boxes laid out by CSS flexbox and grid around text and shapes, with CSS-style
  lengths (numbers, `px` of the project canvas, percent), padding and margin shorthands, inherited
  text style, borders, radii, overflow and post-layout transforms. See `docs/layout.md`.
- `alpha2/layout`: `measureLayout` (box positions, line counts and overflow, measured with the
  engine's fonts) and a builder (`layout`, `box`, `text`, `shape`) from CSS-like props.
- `BrowserBridge.measureLayout()` in `@alpha2-sh/editor`, and `measure_layout` in the Rust engine.
- Colors anywhere in a project may be CSS hex strings, and a color may stand for a solid paint.
- `canonicalProject`, `canonicalRgba` and `canonicalPaint` in `alpha2/project`, returning
  documents in the form the engine writes back (`CanonicalProject`).

### Changed

- `@alpha2-sh/editor` holds documents in canonical form (`EditorDocument.project` is a
  `CanonicalProject`), converting on open, create and every command; its composition helpers
  return results in the form of their input.
- **Breaking:** Rust `Generator::validate` returns a `GeneratorIssue` instead of
  `Option<ShapeIssue>`; `validate_on` checks a generator against a canvas size.

## [0.3.1] - 2026-10-24

### Added

- Browser exports take `videoDecode: "auto" | "software"` (default `auto`); `software` decodes
  source video on the CPU, falling back to `auto` per source where the browser has no software
  decoder (reported in `report.decodeFallbacks` as `kind: "software-unavailable"`). Another value
  is refused with `EditorError` `invalid_video_decode`. The export report now includes
  `videoDecode`.
- `MediabunnyVideoDecoder.open` with `hardwareAcceleration: "prefer-software"` rejects with
  `code: "software_decode_unavailable"` when the browser has no software decoder for the track.
- `FrameSupply` takes `unreadableFrames: "redecode" | "present"` and reports recovery counts in
  `readbackRecovery`.

### Fixed

- Chrome exports and previews no longer fail when the browser intermittently cannot read back a
  hardware-decoded frame (`copyTo` `InvalidStateError`): the read is retried, then the frame is
  decoded again in software, which yields the same pixels. The preview instead shows the frame
  through the browser's own conversion, except for HDR or color-declared sources.

## [0.3.0] - 2026-10-24

### Added

- Shape layers: `Generator::Shapes`, an ordered content tree of groups, rectangles, ellipses,
  polystars, Bezier paths, fills, strokes (with dashes, caps and joins) and trims, in Lottie paint
  order. Every value can be keyframed and positions can follow spatial Bezier curves.
- Deterministic in-house vector rasterizer (new `alpha2-geometry` crate, `alpha2::geometry` in the
  facade) that produces the same bytes natively and in wasm.
- `alpha2/geometry` npm export with the engine's geometry for editors: `shapeBounds`, `hitTest`,
  `nearestPoint`, `pathLength`, `trimPath`, `resamplePath`, `toPath`, `motionPath`.
- Shape errors (`InvalidShape`) report the exact path of the bad item; the project linter flags
  empty subpaths and fills or strokes with no geometry before them.
- Shape masks take any shape geometry (rectangle, ellipse, polystar, path) and a `fill_rule`.
- Effects with multiple inputs: an `EffectDefinition` can declare up to 8 named `inputs`, which an
  effect node connects under `inputs`; WGSL reads them with `sample_<name>(uv)` and
  `size_<name>()`. Multi-pass effects can be built from group compositions.
- `BrowserBridge.registerEffects(definitions)` registers runtime effects and transitions on every
  renderer the bridge creates (preview, worker, after GPU loss, each export attempt); errors are
  `invalid_effect` and `effect_conflict`.
- MOV, Matroska (MKV) and WebM export besides MP4, on the native host, the host protocol,
  `@alpha2-sh/node` and the browser exporter. The container comes from the output extension or
  an explicit `container` field (`--container` on the CLI); codec defaults follow the container
  (H.264 + AAC, or VP9 + Opus for WebM).
- Opus audio: `audioCodec: "opus"` on the host protocol, `--audio-codec opus`, `@alpha2-sh/node`
  and browser `startExport`.
- Software VP9 (libvpx), AV1 (SVT-AV1) and Opus encoders in the pinned FFmpeg SDK, so hosts
  without a GPU encoder can write VP9 or AV1.
- `alpha2/containers` npm export with the shared container/codec table; the host reports it as
  `capabilities.encode.containers`, and export results report the `container` written.
- `alpha2 transcode` writes the container its output extension names.
- Preview resolution scale: `previewScale` bridge option (default 0.5, above 0 up to 8) and
  `BrowserBridge.setPreviewScale(scale)`; at 1 the preview matches export pixel for pixel.
- `BrowserBridge.setPassTiming(enabled)` for per-pass GPU and CPU timing; `diagnostics.host`
  reports render, unchanged-frame, skipped-request and bitmap-transfer counters, render size,
  preview scale and backend; worker-mode diagnostics are forwarded to the main thread.

### Changed

- **Breaking:** `Generator::Shape` (the `shape` generator) is removed; use `shapes`.
- **Breaking:** shape masks have a new layout: `shape` is a shape geometry that holds its own
  center, size and rotation.
- **Breaking:** mask feather is a Gaussian blur (sigma = 0.3125 x feather), so feathered masks
  render differently than in 0.2.x.
- **Breaking:** `MediabunnyMp4Sink` in `alpha2/mediabunny` is renamed `MediabunnySink`; it writes
  MP4, MOV, MKV and WebM.
- **Breaking:** the bound preview canvas's backing store is the size frames render at, not the
  document size; size the canvas on the page with CSS (`EditorPreview` already does).
- **Breaking:** export output paths must end in `.mp4`, `.m4v`, `.mov`, `.mkv` or `.webm` and
  agree with `container`; a mismatch, or a codec the container does not offer, is refused with
  `INVALID_INPUT` before anything opens.
- **Breaking:** host protocol effect requests carry each definition's `inputs`; 0.2.x hosts cannot
  run them.
- The clip transform `position` is an animated point with optional spatial tangents; the old JSON
  form is still accepted.
- MKV and WebM are written bit-exact, so repeated exports are byte-identical.
- Preview playback advances by frame start times and requests each frame once; a frame equal to
  the one on screen is not rendered, presented or copied again, cutting preview CPU use on static
  and generated content.
- Text shaping and rasterization are faster (text crates built at opt-level 3).
- The `alpha2` wasm module is about 540 KB larger for the vector renderer.

### Fixed

- Building the wasm package from a clone on Windows (wasm-opt step).

## [0.2.2] - 2026-10-23

### Added

- `BrowserBridge.measureText(generator)` returns where a text generator draws its text
  (`layout`, `content` and `ink` rectangles in canvas fractions, and `lineCount`) without
  rendering; wasm `WasmTextMeasurer` and Rust `alpha2_engine::measure_text` expose the same.
- `Generator::is_valid` is public in the Rust model.
- `MediabunnyMp4Sink` options `videoLatencyMode` and `stallTimeoutMs` (default 10 s), the
  `videoEncoderLatencyMode` helper, and a `videoLatencyMode` getter; the browser export report
  includes the latency mode used.

### Fixed

- Safari exports no longer stall: the H.264 encoder is opened in realtime mode where quality mode
  produces no output, and an encoder that holds frames without output fails with
  `ENCODE_STALLED` instead of hanging.
- Firefox, where WebGPU refuses `VideoFrame` uploads: presented frames go through
  `createImageBitmap` instead of a 2D canvas draw on the calling thread (new
  `uploadPresentedImageBitmap` engine method).

## [0.2.1] - 2026-10-22

### Added

- Proxy-first preview: `BrowserBridge.setPreviewMedia("original" | "proxies")` and
  `previewMedia` make the preview read fresh proxies wherever they exist; exports are unaffected.
- `preview-proxy` media purpose (`preview_proxy` in `alpha2/assets` and wasm `conformProject`)
  on `alpha2-host conform --purpose` and the host protocol `conform` request.

### Changed

- `BrowserBridge.getAsset` returns the source's original while it is online, even when the preview
  reads a proxy.

## [0.2.0] - 2026-10-22

### Added

- Color emoji and color glyphs in the portable text host: COLR v0/v1 paintings and CBDT/sbix
  bitmaps are drawn identically natively and in wasm; outlines surround color glyphs.
- `EmojiPolicy::Color` (`emojiPolicy: "color"`); emoji graphemes try color fonts first, U+FE0E and
  `monochrome` try the other fonts first.

### Changed

- **Breaking:** `color` is the new default emoji policy, so project text and captions with emoji
  now render in color instead of as monochrome outlines.
- **Breaking:** `OffscreenTextRasterizer`'s `emojiPolicy: "native-color"` is renamed `"color"`.
- The `alpha2` wasm module is larger for the color glyph painter and PNG decoder.

## [0.1.0] - 2026-10-20

### Added

- First release of alpha2, a GPU media engine that renders a timeline project (JSON, schema
  version 1, 120,000 ticks per second) identically in the browser, in native exports and in Rust.
- Project model: video, audio and caption tracks; clips with keyframed transforms, blend modes,
  time remapping and looping; composition node graphs (effects, transitions, transforms, merges,
  mattes, shape masks, groups); fill, shape and text generators; captions with styled text.
- Built-in effects and transitions (blur, glow, chroma key, LUTs and more) plus runtime WGSL
  effects; HDR sources and a configurable color pipeline.
- Audio mixing with EQ, compressor, reverb, ducking, a master limiter and loudness normalization.
- Extension providers for SVG, animated images, Lottie, OpenEXR and image sequences, natively and
  in the browser.
- `alpha2` npm package: wasm engine, player, browser exporter (WebCodecs/mediabunny), frame
  supply, audio worklet, captions, waveform and asset/proxy conform helpers; WebGPU with a WebGL2
  canvas fallback (Chrome 96, Firefox 89, Safari 16.4 or later).
- `@alpha2-sh/editor`: documents, commands, undo, preview workers and a preview/export bridge,
  with React bindings and a native-host client.
- `@alpha2-sh/react`: a React canvas over the browser player.
- `@alpha2-sh/node`: native MP4 export from Node.js 20+ or Electron via `alpha2-host`.
- `alpha2-host` (`export`, `conform`, `serve` with a JSON-lines stdio protocol) and the `alpha2`
  media command (`probe`, `thumbnail`, `transcode`, `export-audio`, `waveform`), built on FFmpeg 8,
  shipped as bundled and thin archives for Linux x64/arm64, macOS arm64 and Windows x64.
- Native GPU rendering on Vulkan, Metal and Direct3D 12 with hardware decode and encode (Vulkan
  Video, VideoToolbox, D3D12VA), proxies, render cache and memory budgets.
- `alpha2` Rust crate (facade over the engine crates) for programs that supply decoded frames and
  take rendered frames or YUV planes; Rust 1.88 or later.

[0.10.0]: https://github.com/alpha2-sh/alpha2/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/alpha2-sh/alpha2/compare/v0.8.1...v0.9.0
[0.8.1]: https://github.com/alpha2-sh/alpha2/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/alpha2-sh/alpha2/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/alpha2-sh/alpha2/compare/v0.6.2...v0.7.0
[0.6.2]: https://github.com/alpha2-sh/alpha2/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/alpha2-sh/alpha2/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/alpha2-sh/alpha2/compare/v0.5.3...v0.6.0
[0.5.3]: https://github.com/alpha2-sh/alpha2/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/alpha2-sh/alpha2/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/alpha2-sh/alpha2/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/alpha2-sh/alpha2/compare/v0.4.6...v0.5.0
[0.4.6]: https://github.com/alpha2-sh/alpha2/compare/v0.4.5...v0.4.6
[0.4.5]: https://github.com/alpha2-sh/alpha2/compare/v0.4.4...v0.4.5
[0.4.4]: https://github.com/alpha2-sh/alpha2/compare/v0.4.3...v0.4.4
[0.4.3]: https://github.com/alpha2-sh/alpha2/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/alpha2-sh/alpha2/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/alpha2-sh/alpha2/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/alpha2-sh/alpha2/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/alpha2-sh/alpha2/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/alpha2-sh/alpha2/compare/v0.2.2...v0.3.0
[0.2.2]: https://github.com/alpha2-sh/alpha2/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/alpha2-sh/alpha2/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/alpha2-sh/alpha2/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/alpha2-sh/alpha2/releases/tag/v0.1.0
