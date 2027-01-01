# Media facts

What alpha2 records of a source file, and how it measures it. The rules are the same on the desktop, on phones and in the browser, so a project imported on one matches the same file on another. `tests/cases/media-evidence-corpus.json` pins the results.

## Length

A file is as long as its last presented packet: `fingerprint.duration_ticks` is where that packet ends on the file's own timeline, at 120,000 ticks per second.

- It is the latest `presentation time + duration - end discard` over all video and audio tracks, whatever their codec. Attached pictures, other tracks and packets outside every edit do not count. A packet that an edit cuts ends at the cut.
- A file whose first packet starts late is as long as its last packet's end, not that end minus the late start.
- A packet without a stated duration lasts what its codec says.
- A picture track of a constant rate ends one frame after its last picture begins, on the same frame grid its pictures are placed on. A last picture that is held longer or cut by more than the container's rounding keeps its stored end.
- Sound that ends less than a millisecond after the last picture does not make the file longer. A file holds whole sound samples and sometimes only whole milliseconds, so the two rarely end at the same tick.
- A file cut short, such as a download that stopped, ends where the last packet it holds whole ends. A packet its index lists beyond that does not count. What it holds plays and exports like any other file, and [`conform`](host-protocol.md#conform) reports it with the issue `cut_short`.
- A read that fails, or is stopped, is an error of the whole measurement and never the end of the file. Nothing of it is kept, so the next request measures again.
- The length a header states is never used on its own, and a length is never estimated from a bit rate.
- A length that cannot be measured is absent, and so is one at or below zero.

| Container | Measured from |
| --- | --- |
| MP4, MOV | Sample tables and movie fragments |
| WAV | Bytes of sound the file holds |
| FLAC | The last frame |
| Ogg | The last page of each stream; the end of the last stream when several follow one another |
| Matroska, WebM | The last clusters |
| MPEG-TS | The last packets |
| MP3 | The frame count of a `Xing`, `Info` or `VBRI` header whose byte count agrees with the file; else every frame |
| AAC (ADTS) | Every frame |

What reads a length needs one: fitting media to it, or trimming to an open end. A file without a length plays, and composes when `trim_end` is given.

### Start

`fingerprint.start_ticks` is where the first picture or sound is, on the same timeline. Most files begin at 0 and have none. A transport stream counts from any time, and a recording or an edit can begin late. Its clock wraps after 26.5 hours; a stream that begins before that is counted on past it.

- It is the earliest presentation time over all video and audio tracks, in the order they are shown, with pictures on their frame grid. An encoder's delay at the start of a sound counts as sound.
- It is absent at 0 and below, and without a length. A comparison never reads it.
- Before it the file has nothing to show. To play a whole file, start its clip's `source_range` at `start_ticks` and end it at `duration_ticks`.

### Remote files

A remote file is measured by range requests. Raw AAC, and MP3 without a usable frame count, can only be counted from the first frame to the last: up to 64 MiB they are read whole, and above that the length is absent. The limit depends only on the format and the byte length.

## Picture

| Fact | Rule |
| --- | --- |
| Size | The picture as shown, in square pixels: the coded picture, cut by the crop of the H.264 or HEVC parameter sets and then by the container's, which is the `clap` box of MP4 and MOV or the `PixelCrop` elements of Matroska, stretched along the longer side of its samples, then turned |
| Pixel shape | The container's, unless it states square samples or none; then the parameter sets' |
| Color | What the container declares, else what the stream declares. The container's declaration is the `colr` box, the Matroska `Colour` element or the `vpcC` box of VP9. The stream's is the VUI of H.264 and HEVC, the sequence header of AV1 or the frame header of VP9, whose color space names a whole recommendation, primaries included |
| Frame rate | Measured from the times at which the first pictures are shown, at least 120 and 4 s of them, without the first one's length and without pictures that no edit shows ([below](#frame-rate)) |
| Transparency | Carried, opaque or not known, from the headers alone. Only an opaque picture hides what lies under it |

Where a file lists several H.264 or HEVC sequence parameter sets, its facts are those of the set that the first picture uses. A container's crop that leaves nothing of a picture does not apply to it.

A still has the size its header gives and square pixels: a print resolution changes nothing. It stands as the Exif orientation of its PNG, JPEG or WebP file says, natively and in the browser, whether or not the metadata starts with `Exif\0\0`.

| Still | Carries transparency | Opaque | Not known |
| --- | --- | --- | --- |
| PNG | Color type 4 or 6, or a `tRNS` chunk | Every other | - |
| JPEG | - | Always | - |
| WebP, lossy | The alpha flag, or an `ALPH` chunk | Without both | - |
| WebP, lossless | The alpha flag or the `alpha_is_used` bit | - | Without both, since the format calls that bit a hint |

### Frame rate

The rate a container declares is never used: it is a guess for variable rates, and a browser does not give it.

- Evenly spaced pictures give the rate of the straight line through their times. A picture that is missing, and a first picture shown at another time than the rest, do not change it.
- A file whose times are rounded, such as the milliseconds of Matroska, and lie on a frame grid has the rate of that grid: its pictures are measured where alpha2 shows them.
- That rate becomes the nearest whole or NTSC rate (such as 30000/1001) when the difference is under 0.026 %, or under what rounded times, such as the milliseconds of Matroska, leave open. Any other rate is kept to a thousandth.
- When more than a quarter of the intervals differ from the middle one by over a quarter, the rate is variable: it is the number of pictures over the time they span.

## Edit lists

An MP4 or MOV track can play pieces of its media, each a range that an edit names.

- A picture plays at the edit's start plus its composition time minus the media time of the edit.
- A picture already on screen where an edit begins is shown from the edit's start until the next picture.
- The last picture of a piece ends where its edit ends. Pictures wholly outside every edit are decoded where others need them, and not shown.
- Sound plays from the first to the last sample of every edit.
- An edit without media is a gap: nothing plays in it.
- Movie fragments keep the times their composition offsets state, negative ones included.

## Sound

A file has sound when it has a track of one of these codecs: AAC, MP2, MP3, Opus, Vorbis, FLAC, ALAC, AC-3, E-AC-3, DTS or PCM, A-law and mu-law included. A track of another codec is listed with the streams, and `audio.stream` counts it, but it gives the fingerprint no audio. An `audio` source whose file has only such tracks is not ready in `conform`, which names the codec (`missing_stream`).

Channels and sample rate are those of the decoded sound. For AC-3, E-AC-3, MP2 and MP3 they come from the sound's own headers, since MP4 and Matroska files often state two channels for any number. Raw AAC does not say in its header whether spectral band replication or parametric stereo follows. A surface that did not decode records the header, and a comparison accepts twice the rate, with equal channels or mono against stereo.

Sound joined without encoding may change its channels, rate or codec partway, and so may an Ogg file of several streams one after another. Its channels are those of the part with the most, and its sample rate that of the first part. Browsers refuse such sound.

## Default track

When a project, a clip or a request names no stream, the default track is read: the first track flagged as default, else the first. Only tracks of the codecs above count for sound. Every video track counts for pictures, so a video in an unsupported codec is reported and not replaced by another track. An attached picture never counts.

## Comparison

Two lengths of the same media agree within the longer of one video frame and one audio packet of 2,048 samples, or within a millisecond for a file with neither. A `content_sha256` on both sides decides alone.
