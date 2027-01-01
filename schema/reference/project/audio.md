# Audio

Clip, track and master audio, buses and sends, and the audio effects.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## AudioProperties

Per-clip audio presentation controls.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `channel_map` | [`ChannelMap`](#channelmap)` \| null` | optional |  | What each project channel plays of the stream's channels. Absent plays every channel, folded by speaker position; a stream of one channel plays on both sides, whatever speaker it names. |
| `effects` | [`AudioEffect`](#audioeffect)`[]` | default `[]` | items <= 16 | Ordered effects applied before the track bus, at most `MAX_CHAIN_EFFECTS` (16). None takes a `sidechain`. |
| `fade_in` | [`MediaTime`](timeline.md#mediatime) | default `0` |  | Fade-in duration measured from the clip's timeline start. Non-negative. |
| `fade_in_shape` | [`FadeShape`](#fadeshape) | default `"linear"` |  | Curve of the fade in. |
| `fade_out` | [`MediaTime`](timeline.md#mediatime) | default `0` |  | Fade-out duration measured back from the clip's timeline end. Non-negative. |
| `fade_out_shape` | [`FadeShape`](#fadeshape) | default `"linear"` |  | Curve of the fade out. |
| `gain` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Animated linear amplitude constrained to `0..=MAX_GAIN`. |
| `muted` | `boolean` | default `false` |  | Silences this clip without removing it. |
| `pan` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Animated stereo position from `-1` (left) to `1` (right). |
| `pitch_cents` | `number` | optional |  | Shifts the clip's pitch by this many cents (100 to a semitone, 1,200 to an octave) without changing its length, within `MAX_PITCH_CENTS` (2400) either way. With `preserve_pitch` the result sits this far from the source's pitch; without it, this far from the pitch the clip's speed gives. The shift time-stretches and then resamples, so formants move with the pitch: it suits speech and intervals of a few semitones, and sounds rougher on music and over wide intervals. No effect on loops or on freezes. |
| `preserve_pitch` | `boolean` | optional |  | Keeps the clip's pitch when its speed is not 1 by time-stretching instead of resampling. No effect at speed 1, on loops or on freezes. |
| `stream` | `integer \| null` | optional | format uint32 | The source's audio stream the clip plays, counted from 0 over the file's audio streams in container order. Absent plays the stream the host picks by default. |

## TrackAudio

Per-track audio bus controls.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `effects` | [`AudioEffect`](#audioeffect)`[]` | default `[]` | items <= 16 | Ordered effects applied to the summed clip signal, at most `MAX_CHAIN_EFFECTS` (16). |
| `gain` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Animated linear bus amplitude constrained to `0..=MAX_GAIN`. |
| `muted` | `boolean` | default `false` |  | Silences this bus on its output, its sends and as a key. |
| `output` | [`BusId`](#busid)` \| null` | optional |  | The bus this track outputs to; absent is the master. |
| `pan` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Animated stereo position applied after the clip mix, from `-1` (left) to `1` (right). |
| `sends` | [`AudioSend`](#audiosend)`[]` | optional | items <= 8 | Copies of this track's signal sent into buses, at most `MAX_AUDIO_SENDS` (8). |
| `solo` | `boolean` | default `false` |  | Restricts the mix to what flows through soloed tracks and buses when any sets this. |

## MasterAudio

Project-wide master bus settings.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `buses` | [`AudioBus`](#audiobus)`[]` | optional | items <= 64 | Buses that tracks and other buses route into before the master, at most `MAX_AUDIO_BUSES` (64). |
| `effects` | [`AudioEffect`](#audioeffect)`[]` | default `[]` | items <= 16 | Ordered effects applied to what is routed to the master, at most `MAX_CHAIN_EFFECTS` (16). |
| `gain` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Animated linear master amplitude constrained to `0..=MAX_GAIN`. |
| `limiter` | [`Limiter`](#limiter)` \| null` | default `{"release_ms":50,"threshold":1}` |  | Final peak limiter. Omitted means `Limiter::default`; an explicit `null` leaves the mix unlimited. |

## AudioBus

A named bus: it sums what tracks and other buses route into it, runs its effects, and
outputs through its fader to another bus or the master.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `effects` | [`AudioEffect`](#audioeffect)`[]` | default `[]` | items <= 16 | Ordered effects applied to the summed input, at most `MAX_CHAIN_EFFECTS` (16). |
| `gain` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Animated linear bus amplitude constrained to `0..=MAX_GAIN`. |
| `id` | [`BusId`](#busid) | required |  | Stable identity, unique among the project's buses. |
| `muted` | `boolean` | default `false` |  | Silences this bus on its output, its sends and as a key. |
| `name` | `string` | default `""` |  | Display name. |
| `output` | [`BusId`](#busid)` \| null` | optional |  | The bus this one outputs to; absent is the master. |
| `pan` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Animated stereo position applied after the effects, from `-1` (left) to `1` (right). |
| `sends` | [`AudioSend`](#audiosend)`[]` | optional | items <= 8 | Copies of this bus's signal sent into other buses, at most `MAX_AUDIO_SENDS` (8). |
| `solo` | `boolean` | default `false` |  | Restricts the mix to what flows through soloed tracks and buses when any sets this. |

## BusId

A stable audio-bus identifier.

Type: `string`; length >= 1, length <= 256.

## AudioSend

A copy of a track's or bus's signal added into a bus.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `gain` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":1}` |  | Animated linear amplitude of the copy, constrained to `0..=MAX_GAIN`. |
| `tap` | [`SendTap`](#sendtap) | default `"post_fader"` |  | Where the copy is taken. |
| `to` | [`BusId`](#busid) | required |  | The bus that receives the copy. |

## AudioNodeRef

A track or a bus, named by its id.

| Form | Limits | Text |
|---|---|---|
| `{ track }` |  | A track. |
| `{ bus }` |  | A bus. |

### Form { track }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `track` | [`TrackId`](timeline.md#trackid) | required |  | A stable timeline-track identifier. |

### Form { bus }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `bus` | [`BusId`](#busid) | required |  | A stable audio-bus identifier. |

## SendTap

Where a send takes its copy of the signal.

| Value | Text |
|---|---|
| `"post_fader"` | After the fader and pan. |
| `"pre_fader"` | After the effects, before the fader and pan. |

## ChannelMap

What the left and right channels play of a stream's channels: each a sum of weighted
channels, where terms naming one channel add. A mono project plays the average of the two
rows. At least one row has a term.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `left` | [`ChannelTerm`](#channelterm)`[]` | required | items <= 24 | What the left channel plays, at most `alpha2_media::MAX_AUDIO_CHANNELS` terms; empty is silence. |
| `right` | [`ChannelTerm`](#channelterm)`[]` | required | items <= 24 | What the right channel plays, at most `alpha2_media::MAX_AUDIO_CHANNELS` terms; empty is silence. |

## ChannelTerm

One channel of a stream and its weight in a row of a `ChannelMap`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `channel` | `integer` | required | format uint32 | A channel of the stream, by index from 0, below `alpha2_media::MAX_AUDIO_CHANNELS`. |
| `gain` | `number` | default `1` |  | Its weight, at most `MAX_CHANNEL_GAIN` (16) either way; negative inverts polarity. |

## AudioEffect

A serializable audio effect applied to a clip, a track, a bus or the master.

An effect with a `sidechain` follows the level of that track or bus instead of its own
input: its signal after its effects and before its fader and pan. A clip's effects take
none.

A clip's effects start with the clip and stop at its end, tail included. Where the next clip
of the track is joined to it, as the two parts of a cut are, both are heard, their effects
say the same and no fade lies between them, the effects run on into the next clip and stop
at the end of the last one.

A parameter documented as animated is keyed in timeline time and evaluated at every 32nd
sample of the effect's own input, counted from timeline zero; the effect moves in a straight
line between two such points. A constant parameter keeps its exact value.

### type: "eq"

Cascaded biquad sections.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `bands` | [`EqBand`](#eqband)`[]` | required | items <= 16 | Ordered filter sections, 1 to `MAX_EQ_BANDS` (16) of them. |

### type: "compressor"

Lookahead dynamic range compression with linked channels.

With the level `x`, the threshold `T`, the ratio `R` and the knee `W` in decibels, the
gain is 0 dB while `2 (x - T) < -W`, `(1/R - 1) (x - T + W/2)^2 / (2 W)` while
`2 |x - T| <= W`, and `T + (x - T) / R - x` above; the makeup gain is added to it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `attack_ms` | `number` | required |  | Attack time in milliseconds, positive and at most `MAX_ENVELOPE_MS` (10000). |
| `detector` | [`Detector`](#detector) | default `"peak"` |  | How the level is measured. |
| `detector_filter` | [`DetectorFilter`](#detectorfilter)` \| null` | optional |  | A filter before the detector. |
| `knee_db` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Animated width of the knee centered on the threshold, in decibels from 0 (a hard knee) to `MAX_KNEE_DB` (24). |
| `lookahead_ms` | `number` | default `0` |  | Lookahead in milliseconds, at most `MAX_LOOKAHEAD_MS` (100). Reported as graph latency. |
| `makeup_db` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Animated gain applied after the reduction, in decibels, at most `MAX_MAKEUP_DB` (24) either way. |
| `ratio` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated downward ratio, from one (unity) to `MAX_COMPRESSOR_RATIO` (100). |
| `release_ms` | `number` | required |  | Release time in milliseconds, positive and at most `MAX_ENVELOPE_MS` (10000). |
| `sidechain` | [`AudioNodeRef`](#audionoderef)` \| null` | optional |  | The track or bus whose level drives the reduction; absent, the effect's own input. |
| `threshold_db` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated level above which gain reduction begins, in decibels from `MIN_LEVEL_DB` (-96) to 0. |

### type: "expander"

Downward expansion with linked channels; with a high ratio, a gate.

The level is a peak follower with the attack and release times. Under the threshold
`T` a level `x` in decibels asks for `min((T - x) (R - 1), range_db)` decibels of
attenuation. The gain opens with the attack time; before it closes it holds for
`hold_ms`, then closes with the release time.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `attack_ms` | `number` | required |  | Attack time in milliseconds, positive and at most `MAX_ENVELOPE_MS` (10000). |
| `detector_filter` | [`DetectorFilter`](#detectorfilter)` \| null` | optional |  | A filter before the detector. |
| `hold_ms` | `number` | default `0` |  | Hold time in milliseconds, at most `MAX_HOLD_MS` (10000). |
| `lookahead_ms` | `number` | default `0` |  | Lookahead in milliseconds, at most `MAX_LOOKAHEAD_MS` (100). Reported as graph latency. |
| `range_db` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":96}` |  | Animated limit of the attenuation, in decibels from 0 to `MAX_EXPANDER_RANGE_DB` (96), which is the default. |
| `ratio` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated ratio, from one (unity) to `MAX_COMPRESSOR_RATIO` (100): under the threshold the output falls this many decibels for each decibel the level falls. |
| `release_ms` | `number` | required |  | Release time in milliseconds, positive and at most `MAX_ENVELOPE_MS` (10000). |
| `sidechain` | [`AudioNodeRef`](#audionoderef)` \| null` | optional |  | The track or bus whose level drives the gain; absent, the effect's own input. |
| `threshold_db` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated level below which attenuation begins, in decibels from `MIN_LEVEL_DB` (-96) to 0. |

### type: "delay"

A feedback delay line: each channel repeats after `time_ms`. With the sample `x` and
the line's oldest sample `d`, the line takes `x + feedback * d` and the output is
`x * (1 - mix) + d * mix`. It adds no latency.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `feedback` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated share of the delayed signal fed back into the line, from 0 to `MAX_DELAY_FEEDBACK` (0.95). |
| `mix` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated wet mix, in `0..=1`. |
| `time_ms` | `number` | required |  | Delay time in milliseconds, from 1 to `MAX_DELAY_MS` (2000). |

### type: "matrix"

A two-by-two gain matrix over the stereo pair: the left output is
`left[0] * L + left[1] * R` and the right `right[0] * L + right[1] * R`. Width, swap,
mono, polarity and balance are settings of it. A mono mix takes
`((left[0] + left[1]) + (right[0] + right[1])) / 2` times the sample.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `left` | `[`[`Animated`](animation.md#animated)`<number>, `[`Animated`](animation.md#animated)`<number>]` | required |  | The animated gains the left output takes from left and right, each at most `MAX_MATRIX_GAIN` (4) either way. |
| `right` | `[`[`Animated`](animation.md#animated)`<number>, `[`Animated`](animation.md#animated)`<number>]` | required |  | The animated gains the right output takes from left and right, each at most `MAX_MATRIX_GAIN` (4) either way. |

### type: "ducker"

Lowers the signal while its key sounds.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `attack_ms` | `number` | required |  | Attack time in milliseconds, positive and at most `MAX_ENVELOPE_MS` (10000). |
| `depth_db` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated maximum attenuation in decibels, from `MIN_LEVEL_DB` (-96) to 0. |
| `release_ms` | `number` | required |  | Release time in milliseconds, positive and at most `MAX_ENVELOPE_MS` (10000). |
| `sidechain` | [`AudioNodeRef`](#audionoderef) | required |  | The track or bus whose level drives the attenuation. |
| `threshold` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated linear key level above which attenuation begins. Positive. |

### type: "reverb"

Schroeder reverberation.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `damping` | `number` | required |  | High-frequency damping, in `0..=1`. |
| `mix` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated wet mix, in `0..=1`. |
| `room_size` | `number` | required |  | Room size, in `0..=1`. |

## EqBand

A single equalizer section stored independently from its DSP implementation.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `frequency_hz` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated center or corner frequency in hertz, within `EQ_FREQUENCY_RANGE_HZ`. |
| `gain_db` | [`Animated`](animation.md#animated)`<number>` | default `{"mode":"constant","value":0}` |  | Animated gain of a peaking or shelving band in decibels, at most `MAX_EQ_GAIN_DB` (36) either way. Ignored by the other shapes. |
| `kind` | [`EqBandKind`](#eqbandkind) | required |  | Filter shape. |
| `q` | [`Animated`](animation.md#animated)`<number>` | required |  | Animated resonance, within `EQ_Q_RANGE`. Larger values produce narrower bands. |

## EqBandKind

The filter shape of one equalizer band, by the Audio EQ Cookbook's second-order forms.

| Value | Text |
|---|---|
| `"peaking"` | Bell-shaped parametric band. |
| `"low_pass"` | Second-order low-pass. |
| `"high_pass"` | Second-order high-pass. |
| `"low_shelf"` | Raises or lowers everything below the corner by `gain_db`, half of it at the corner. |
| `"high_shelf"` | Raises or lowers everything above the corner by `gain_db`, half of it at the corner. |
| `"notch"` | Removes the center frequency and passes the rest. |
| `"band_pass"` | Passes the center frequency at unity and falls away on both sides. |
| `"all_pass"` | Passes every frequency at unity and turns the phase through 180 degrees at the center. |

## Limiter

Final peak limiter placed at the end of the master bus.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `release_ms` | `number` | required |  | Release time in milliseconds, positive and at most `MAX_ENVELOPE_MS` (10000). |
| `threshold` | `number` | required |  | Linear ceiling, positive and at most `MAX_GAIN` (16). One is full scale. |

## Detector

How a compressor measures the level it compresses by.

| Value | Text |
|---|---|
| `"peak"` | The largest sample magnitude, smoothed by the attack and release. |
| `"rms"` | The square root of the mean square, smoothed by the attack and release: a sine reads 3 dB under its peak. |

## DetectorFilter

One static filter before a compressor's or expander's level detector, so that only a band
of the detected signal drives the gain. A compressor with a high-pass here is a de-esser.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `frequency_hz` | `number` | required |  | Center or corner frequency in hertz, within `EQ_FREQUENCY_RANGE_HZ`. |
| `kind` | [`EqBandKind`](#eqbandkind) | required |  | Filter shape. A peaking or shelving shape has a gain of 0 dB. |
| `q` | `number` | required |  | Resonance, within `EQ_Q_RANGE`. |

## FadeShape

Curve applied by a clip's fade in and fade out.

| Value | Text |
|---|---|
| `"linear"` | Amplitude moves linearly. Two linear fades over one overlap dip by 6 dB. |
| `"equal_power"` | Amplitude follows a quarter sine. Two of these crossfade at constant power. |
