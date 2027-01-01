# Keyframes and curves

How an animated value of a project document moves: the modes a value can be in, the curve between two keyframes, what happens outside the keyframes, a clip's source time as a curve, and the tools for editing all of it. The JSON Schema (`schema/project.v1.schema.json`) states the shapes; this page states the meaning.

## Modes

An animated value is an object with a `mode`:

| `mode` | Value |
|---|---|
| `constant` | `value`, at every time |
| `keyframes` | `keyframes`, in strictly ascending `time`, at most `MAX_KEYFRAMES`; optionally `before` and `after` |
| `split` | `channels`, one animated number per component (see [Split values](#split-values)) |
| `path` | a position a fraction of the way along a path (see [Positions](#positions)) |
| `data` | a channel of a data set, followed at render time |

A mask's path (a clip's `masks` or a `shape_mask` node's) also takes a `data` form that names `channels` instead of one `channel`: 3 to 64 distinct channels of a `points` set, one vertex each, joined by straight segments and joined back to the first when `closed`. Each vertex reads its channel as a position bound with the path's `data`, `via` and `space` would, and `bake` writes the path as path keyframes.

A text style value (a text's or a caption's `fill`, a stroke's `color` and `width`, a shadow's `color`, `offset` and `blur`, a text box's `color`, `padding`, `radius`, `offset` and border, a layout box's `fill`, `strokes` and `shadows`) is written bare when it is constant, or as a `constant` or `keyframes` value, told apart by its `mode` key. Its keyframes are on the clock of the text that holds it, as the text's animators are, and it takes no `split` or `data` mode. A run of a layout text takes constant ones only.

A keyframe is `{ "time", "value", "interpolation" }`. `time` is in ticks on the clock of whatever holds the value: timeline time for a clip's `visual`, masks and transitions and for bus settings, composition time for an effect node's parameters, picture time for shapes and layout generators. On a keyframe the value is exactly the keyframe's `value`, whatever the curve.

## Interpolation

`interpolation` says how the value moves from its keyframe to the next. With `p` the fraction of the segment's time that has passed (0 on the keyframe, 1 on the next), `v0` and `v1` the two values:

| `type` | Value at `p` | Fields |
|---|---|---|
| `hold` | `v0` | none |
| `linear` | `v0 + (v1 - v0) * p` | none |
| `cubic_bezier` | `v0 + (v1 - v0) * y(p)`, with `y` the CSS `cubic-bezier(x1, y1, x2, y2)` timing curve | `x1`, `y1`, `x2`, `y2` |
| `value_bezier` | the cubic Bezier through `(0, v0)`, `(x1, v0 + leave)`, `(x2, v1 + arrive)`, `(1, v1)`, read at time `p` | `leave`, `arrive`, and `x1` with `x2` or neither |
| `steps` | `v0 + (v1 - v0) * s`, with `s` the CSS `steps(count, position)` staircase | `count`, `position` |
| `points` | `v0 + (v1 - v0) * t(p)`, with `t` straight lines from `(0, 0)` through each point to `(1, 1)`, CSS `linear()` | `points` |

`cubic_bezier` is a timing curve: it says how much of the way to the next value the value has gone, so it does nothing between two equal keyframes, and its shape changes when either value does. `y1` and `y2` may leave `0..=1`, which overshoots. `x1` and `x2` may be any pair for which the curve never runs backwards in time: `x1 >= 0`, `x2 <= 1`, and `x2 >= x1` or `(x1 - x2)^2 <= x1 * (1 - x2)`. Every pair inside the CSS range `0..=1` qualifies; `x1` reaches 4/3 and `x2` reaches -1/3 with the right partner.

`value_bezier` is a value curve, the curve of a graph editor: its control points are stated in the value's own unit, `leave` above this keyframe's value and `arrive` above the next one's. It can move between two equal keyframes, and a handle keeps its slope when a keyframe's value is edited. Without `x1` and `x2` the control points sit at one third and two thirds of the segment, which makes the segment the cubic Hermite curve with end slopes `3 * leave` and `-3 * arrive` per segment length. With them (the same rule as for `cubic_bezier`) they sit at those fractions, which is a weighted handle. Only numbers take it: an animated number, a channel of a split value, and an effect parameter between two `float` keyframes.

`steps` has `count` equal steps (1 to `MAX_EASING_STEPS`, 65,536) and a `position`: `end` (the default) rises at the end of each step, `start` at the start, `none` at neither end of the segment (it needs 2 steps), `both` at both. On step `i` (from 0) the output is `i / count`, `(i + 1) / count`, `i / (count - 1)` or `(i + 1) / (count + 1)` in that order. A keyframe segment is stepped by whole ticks: with the segment `length` ticks long, step `i` starts on the first tick at or after `i * length / count`, found in integer arithmetic.

`points` lists at most `MAX_EASING_POINTS` (256) points `{ "x", "y" }` with `x` rising strictly between 0 and 1. `y` may leave `0..=1`.

An `easing` (a transition's, a caption highlight's) is a timing curve without a hold: `linear`, `cubic_bezier`, `steps` or `points`. It has no ticks, so `steps` takes the step `floor(p * count)`.

### What a property clamps

A curve may leave the range of its property, by an overshooting timing curve or by a value curve's handles. The property's range is applied after the curve: an opacity is cut off at 0 and 1, a gain at 0 and `MAX_GAIN`, a pan at -1 and 1, an effect parameter at its own bounds. Keyframe values themselves must be inside the range. Rotations, positions and scales have no range.

## Before and after the keyframes

A `keyframes` value says what it does before its first keyframe (`before`) and after its last (`after`). `hold` is the default and is not written.

| Word | Value outside the keyframes |
|---|---|
| `hold` | the nearest keyframe's value |
| `linear` | a straight line at the slope the curve has at that end |
| `repeat` | the keyframes again, from the first |
| `repeat_offset` | the keyframes again, each pass starting where the last one ended |
| `ping_pong` | the keyframes again, every other pass backwards |

The keyed range, from the first keyframe's time to the last's, is one period. Under `after: "repeat"` and `after: "repeat_offset"` the last keyframe's time already belongs to the next pass: it shows the first keyframe's value (plus the offset), so a period is exact and a looped render has no doubled frame. `ping_pong` and `repeat_offset` are continuous there. The slope `linear` continues is that of the end's first control leg that has a time extent: a `hold` or `steps` segment continues level, a `linear` one along itself.

`linear` is refused where a value only holds (text, `enum` and `bool` effect parameters), and `repeat_offset` where a value has no difference to add (colors, paints, paths, layout lengths, text). A value with one keyframe is that keyframe everywhere.

## Split values

A two-component value (a scale, a size), a position, and a `vec2` or `vec4` effect parameter can be split into channels:

```json
{ "mode": "split", "channels": [
  { "mode": "keyframes", "after": "ping_pong", "keyframes": [
    { "time": 0, "value": 0.2, "interpolation": { "type": "value_bezier", "leave": 0, "arrive": 0 } },
    { "time": 60000, "value": 0.8, "interpolation": { "type": "linear" } } ] },
  { "mode": "constant", "value": 0.5 } ] }
```

Each channel is a whole animated number: its own keyframes at its own times, any interpolation including a value curve, its own `before` and `after`, or its own data binding. There are two channels for a two-component value, a position or a `vec2`, and four for a `vec4`. A channel cannot itself be split. A split position has no spatial path: it is wherever its two numbers put it. Paths in reports and edit targets name a channel as `<property>.channels[i]`.

## Positions

A position keyframe adds `out_tangent` and `in_tangent`, each relative to its keyframe. With both facing tangents zero the position moves in a straight line; otherwise it travels along the cubic Bezier through them, and the interpolation sets how far along the curve's length it is, so the speed along the path follows the timing curve whatever the path's shape. Length is measured as it shows on screen. A position keyframe takes every interpolation but `value_bezier`.

A position can also be put on a path directly:

```json
{ "mode": "path",
  "path": { "subpaths": [ { "closed": false, "vertices": [
    { "point": { "x": 0.2, "y": 0.3 }, "out_tangent": { "x": 0.3, "y": 0 } },
    { "point": { "x": 0.8, "y": 0.7 }, "in_tangent": { "x": 0, "y": -0.25 } } ] } ] },
  "distance": { "mode": "keyframes", "keyframes": [
    { "time": 0, "value": 0, "interpolation": { "type": "cubic_bezier", "x1": 0.42, "y1": 0, "x2": 0.58, "y2": 1 } },
    { "time": 120000, "value": 1, "interpolation": { "type": "hold" } } ] } }
```

`path` has one subpath of 2 to `MAX_MOTION_PATH_VERTICES` (256) vertices. `distance` is an animated number, the fraction of the path's length traveled: 0 is the first vertex and 1 the end. On an open path it is clamped to `0..=1`; on a closed one it wraps, so 1.25 is a quarter of the way round again. Being a number, it takes value curves, `before` and `after`, and a data binding (`<property>.distance`).

`"orient": "path"` on visual properties adds the direction of the position's path to `rotation_degrees`: of the spatial curve between two keyframes, or of a `path` position's path. It is the path's direction, not the travel's, so a value that backs up along its path (an overshooting curve, a `ping_pong` pass) keeps pointing forwards. While a keyed position holds, it keeps the direction the next move starts with, and after the last move the one that move ended with. A constant, split or data-bound position has no path and adds nothing.

## Time curves

A clip's `time_map` says which source time it shows at each timeline time: `forward` (the default) and `reverse` stretch the source range over the timeline range, `freeze` holds one instant, `loop` repeats the source range, and `curve` keys the source time itself, for speed ramps, reverse play and holds inside one clip:

```json
{ "type": "curve", "keyframes": [
  { "time": 0, "source_time": 0, "interpolation": { "type": "value_bezier", "leave": 0, "arrive": -80000 } },
  { "time": 120000, "source_time": 240000, "interpolation": { "type": "hold" } },
  { "time": 180000, "source_time": 240000, "interpolation": { "type": "linear" } },
  { "time": 240000, "source_time": 120000, "interpolation": { "type": "linear" } } ] }
```

Time keyframe rules:

- Shape: `{ "time", "source_time", "interpolation" }` with 2 to `MAX_KEYFRAMES` keyframes.
- `time`: strictly ascending timeline ticks; keyframes may lie outside the clip's timeline range.
- `source_time`: source ticks within the clip's `source_range`.
- `interpolation`: any numeric interpolation kind; `value_bezier` `leave` and `arrive` are in ticks of source time.
- `before` and `after`: same extrapolation modes as [Before and after the keyframes](#before-and-after-the-keyframes) (`linear` continues at the end speed, `repeat_offset` repeats a speed pattern while advancing source time, `ping_pong` alternates forward and backward).
- Segment limit: at most `MAX_KEYFRAMES` segments inside the clip's timeline range, counting repetitions.

The speed is the curve's slope: 1 is the source's own speed, 0 a held frame, a falling curve plays backwards. At a timeline tick the clip shows the curve's value rounded down to a tick and then held inside the source range. `hold`, `linear` and `steps` segments and the placement outside the keyframes are integer arithmetic on ticks; the curved kinds are evaluated in 64-bit floating point between the two tick values. `clipSourceTime` in `@alpha2-sh/editor` computes the same tick, and `tests/golden/time-rules-corpus.json` pins it.

Three curves are the other time maps exactly: two `linear` keyframes from the timeline start at the source start to the timeline end at the source end are `forward`, in picture, sound and what the clip asks of its source; keyframes of one value are a `freeze` at it; and one `linear` pass over the source range with `after: "repeat"` is a repeating `loop`. A falling curve is not `reverse`: it shows the instants it names, while `reverse` counts project frames from the clip's end: a frame shows the instant as long after the source start as the next frame starts before the end (scaled by the clip's speed). A clip of whole frames thus shows the forward clip's frames in the opposite order, and a clip with an edge inside a frame keeps each picture when either edge is trimmed or the clip is cut. A last frame that the end cuts short holds the source start, since the clip has no earlier source. A backward pass of a `ping_pong` loop follows the same rule within its pass. To show a source's frames last to first with a curve, key the frame starts, the first keyframe at the last frame's start.

Decoding a falling stretch costs what a reversed clip costs: the native host and the mediabunny adapter decode backward a window at a time, phone exports and previews keep the frames they decode on the way within their frame budget, and the WebCodecs adapter seeks for every frame played backward. A curve that turns often seeks at each turn.

The curve is a function of timeline time and does not read the clip's ranges. Trimming a clip changes its timeline range only, a split gives each part the keyframes that decide it, and a move shifts the keyframes, so the parts show and sound what the whole did. The clip's `source_range` is the window the curve may name and what the clip asks of its source.

### On a media node

A `media` node of a composition takes a `time_map` in place of its `start`: `{ "keyframes", "before", "after" }`, with 1 to `MAX_KEYFRAMES` time keyframes as above, `time` in ticks of the composition's time and `source_time` in ticks of the source from its beginning, zero or later. It is After Effects' time remap. One keyframe is a freeze. The node shows the curve's value rounded down to a tick and held at zero or later, with no source range to hold it inside; for a composition source it is the time that composition is drawn at. A value bound to data read through the node follows the curve, and `bake` writes it over the composition times the node shows. A `time_map` beside a non-zero `start` is refused.

### Between two frames

A clip of a video track, and a `media` node of a composition, take `frame_interpolation`. `hold`, the default, shows the frame presented at the source time. `mix` shows that frame and the one after it, added in the project's blend space at weights `1 - w` and `w`, where `w` is how far the time lies from the first frame's timestamp to the second's. It smooths slow motion, a time curve, and a source whose frame rate is not the project's. It does not estimate motion: something that moves far between two frames shows twice, faintly.

On a frame's own timestamp a mix is that frame, bit for bit. A source's last frame is shown alone, and so is a frame whose follower the runtime cannot supply; a capability report says under `features["frames.following"]` whether it can. A clip that mixes is rendered, never packet copied. A clip that does not mix asks for and decodes exactly the frames it did without the option.

### Sound on a time curve

Without `audio.preserve_pitch` the clip's sound is resampled along the curve: its pitch rises and falls with the speed, and a falling curve plays it backwards. Where the curve stands still (a `hold`, a `steps` segment, a line between equal values) the clip is silent, and the sound fades over 5 ms into and out of each still part. A turn from rising to falling is continuous. Of the repetitions, a `repeat` wrap jumps and fades 5 ms on both sides, as a loop's wrap does; `repeat_offset` and `ping_pong` are continuous.

With `preserve_pitch` each rising or falling stretch of the curve is time-stretched on its own at the source's pitch, played backwards where it falls, with a 5 ms fade where two stretches meet; still parts are silent. Near a turn and along a very slow ramp the stretch works at extreme ratios, where it sounds granular. `pitch_cents` shifts the pitch in either case, from the source's pitch with `preserve_pitch` and from the pitch the speed gives without it. A clip on a time curve that keeps or shifts its pitch counts as one audio effect in a project's budget.

All of it depends only on the sample's position in the project, so the mix is the same bits in any block size, after a seek, natively and in the browser.

### Data and captions through a time curve

Data on a source's clock read through a clip (`via`), captions made from a source's words, and edit ranges and split times given on a source's clock follow the curve: a word is shown each time the curve shows its source time, in every stretch that passes it. A `linear` data set read through a curved segment is not linear in timeline time, so `bake` writes one keyframe per project frame there, as it does for a binding in canvas space.

### Editing a clip on a time curve

`alpha2/edit` treats the curve as part of the clip. `split` gives each half the keyframes that decide it and leaves the source range. `trim`, `rippleTrim`, `rollTrim` and `slide` move the timeline range only, and a clip on a curve can always be extended, since the curve is defined at every tick. `slip` adds its delta to every `source_time`, as far as the source range allows. `retime` scales the keyframe times from the clip's start, so the clip plays the same source in its new length; a length that would put two keyframes on one tick is refused (`collapsed_time_map`), and so is `reverse` (`unsupported_time_map`). Moves and ripples carry the keyframes with the clip. The engine's `remove_ranges` and `split_at` cut a clip on a curve like any other, exactly.

### Time curve services

`alpha2/curves` (and `alpha2_eval` in Rust) answers what a speed editor needs, from the engine's own code:

| Function | Result |
|---|---|
| `timeCurveFromSpeeds` (`time_curve_from_speeds`) | the time curve of speed points `{ time, speed }`: the speed is linear between points, of either sign, and two points at one time are a jump. Each keyframe holds the integral of the speed, rounded down to a tick, and the curve stays within one tick of the integral between them. Its `before` and `after` are `linear`, so the first and last speeds go on. It comes with the least and greatest source time it names, which the clip's `source_range` has to cover |
| `sampleTimeCurve` (`sample_time_curve`) | the source time and the speed of a clip at each time, for any time map: a forward clip's speed is the ratio of its two lengths, a freeze's 0, a curve's its slope |
| `timeCurveSegments` (`time_curve_segments`) | each segment's ends and control points in (timeline tick, source tick), for drawing the curve and its handles |
| `clipStretches` (`clip_stretches`) | the spans of a clip over which its picture's source time rises, falls or stands still, each with the least and greatest source tick it shows |
| `insertTimeKey` (`insert_time_key`) | a keyframe added at a time, after which the curve names source times within one tick of those it named; a `linear` line from an upright end is held as by `insertKey`; refused where an added keyframe names a source time outside the clip's source range |
| `timeAutoTangents` (`time_auto_tangents`) | `value_bezier` handles from the neighboring keyframes, by the modes of `autoTangents`; `monotone` keeps a rising run rising, so a ramp never plays backward |
| `clipSourceTimes` (`picture_source_time`) | the source tick a clip's picture shows at each timeline time |
| `clipTimelineRanges` (`ClipTimes::timeline_ranges`) | for a range of source time, every timeline range at which the clip shows a time inside it |
| `clipTimelineTimes` (`ClipTimes::timeline_times`) | for a source instant, the timeline time at which each stretch that passes it reaches it |

The last three answer for every time map. A curve has no single inverse, so `clipTimelineTime` in `@alpha2-sh/editor` answers `undefined` for one; `clipTimelineTimes` gives every answer.

A compose spec states a changing speed on a video without ticks: `media.speed_points` is a list of `{ "at": seconds, "speed" }`, linear between points, 0 holding the frame, and the node's natural length is the time its speeds take to play the trimmed range. `media.reverse` plays the trimmed range backward. Neither goes with a loop, and `speed_points` not with a `speed` other than 1 or a stretch to fit.

## Curves on sound

A gain or a pan (of a clip, a track, a bus, a send or the master) is read every 32 samples and moves in a straight line between two readings, which follows every kind of curve closely. Where the value steps or turns, the 32 samples that hold that moment are read one by one, so the change lands on its own sample: at a keyframe, at a jump of `steps`, at a wrap of `repeat` or `repeat_offset`, at a turn of `ping_pong`, and at every repetition of these.

An animated effect parameter is read every 32 samples of the effect's input and moves in a straight line between two readings everywhere. A jump of `steps`, a `hold` or a wrap that falls inside those 32 samples (0.7 ms at 48 kHz) is heard as a ramp across them.

Both depend only on the sample's position in the project, so a mix is the same bits in any block size and after a seek.

## The same bits everywhere

Every curve is evaluated in 64-bit floating point with addition, subtraction, multiplication and division only, from control values read as 32-bit floats. A Bezier's time is solved by at most 8 Newton steps from `u = p` (tolerance `1e-12`, giving up below a slope of `1e-9`) and then at most 64 bisection steps. Mapping a time into a repeating range and placing a step are integer arithmetic on ticks. So a native build, the browser build and the JavaScript mirror in `alpha2/curves` (`cubicBezierAt`, `valueCurveAt`, `curveValueAt`, `stepsAt`, `pointsAt`) give the same bits, and a display of a keyframed value can match the render exactly. `tests/golden/time-rules-corpus.json` pins the values for all of them.

Named easings that are not a single cubic (see below) and springs are made once into `points` tables by fixed arithmetic, so they add nothing to the evaluator.

## Named easings and springs

`EASING_PRESETS` in the TypeScript and Python packages, `alpha2_model::easing_presets::named` in Rust and `easingPreset` in `alpha2/curves` give the same 37 easings: `linear`, the CSS curves (`ease`, `ease-in`, `ease-out`, `ease-in-out`), `step-start`, `step-end`, and the `ease-in-`, `ease-out-` and `ease-in-out-` form of `sine`, `quad`, `cubic`, `quart`, `quint`, `expo`, `circ`, `back`, `elastic` and `bounce`. The in and out forms of `quad`, `cubic` and `back` are exact `cubic_bezier` curves. The others are `points` tables within 0.0005 of Penner's equations, of at most 192 points. `schema/easing-presets.v1.json` holds them all.

A spring (`alpha2_model::easing_presets::spring`, `springEasing` in `alpha2/curves`, `{ "type": "spring" }` in a compose spec) is the motion of a mass on a damped spring from 0 to 1, as a `points` table over the time the spring takes to stay within 0.001 of 1, together with that time. Use the time as the length of what the easing drives. A spring that would take more than 60 seconds to settle is refused.

A compose spec's easing is any of the names above, a CSS function (`cubic-bezier(...)`, `steps(...)`, and `linear(...)` when it starts at 0, ends at 1 and rises in input), a spring, or an easing object.

## Editing curves

`alpha2/curves` (and `alpha2_eval::curves` in Rust) answers what a graph editor needs from the engine's own code, so the editor shows and edits exactly what is rendered:

| Function | Result |
|---|---|
| `curveSegments` | each segment's ends and, for a Bezier kind, its two control points in (time, value), the same for a timing curve and for the value curve that draws the same line |
| `sampleCurve` | value and velocity (per second) at each time, with extrapolation |
| `curveRange` | the least and greatest value over a range, including what a curve shows between keyframes |
| `insertKey`, `insertPointKey` | a keyframe added without changing the curve, or a position's path and its speed along it; where the value goes on in a `linear` line from an end at which the segment stands upright (a `cubic_bezier` with `x2` 1 or `x1` 0), one more keyframe outside holds that line; `insertKey` is refused where an added keyframe holds a value outside the range given (the property's), and both where a keyframe outside would change the passes of the other end |
| `toValueCurves`, `toTimingCurves` | timing curves and straight lines as value curves, and back (not between equal keyframes) |
| `autoTangents` | handles computed from the neighboring keyframes: `smooth` (Catmull-Rom), `monotone` (never leaves the range of two neighbors), `flat`, `linear` |
| `curveFromSlopes`, `curveFromHandlePoints`, `curveFromSpeedInfluence`, `containCurve` | a value curve from another tool's numbers (see the table below) |
| `materializeCurve` | what `before` and `after` show over a range, written out as keyframes |
| `pathAngle` | what `orient: "path"` adds at a time |
| `pathToKeys` | a position on a path written as position keyframes over a range: the same path at the same speed (see below) |
| `easingPreset`, `springEasing` | the named easings and springs above |
| `timingCurveBetween`, `valueCurveBetween` | the part of one curve between two fractions of its segment, in JavaScript |

A part of a curve is the curve: both Bezier kinds are cut by subdivision, and the part's handles are rounded to 32-bit floats. A timing curve whose part ends where it began (the value went out and came back) becomes a value curve, the only kind that can draw it. A part of a `steps` segment is `hold` keyframes, one where each value starts; a part of a `points` segment is the points inside it.

`pathToKeys` converts a `path` position into position keyframes over a range:

- Materializes `distance` over the range (like `materializeCurve`) and cuts it wherever direction reverses, at each path vertex, and at open path ends.
- Subdivides each covered path cubic into its own segment with its timing curve; a `value_bezier` becomes the equivalent timing curve, and `steps` becomes held keyframes.
- Cuts fall on whole ticks, so adjacent keyframes may differ by up to one tick of travel; both sides of the result hold.
- Because a keyed position points in the direction of travel, `orient: "path"` flips 180 degrees where `distance` backs up compared to the `path` mode.

`curveFromSpeedInfluence` follows the formula the After Effects scripting community documents for speed and influence. It has not been checked against the application.

## Converting from other tools

`D` is the segment's length in seconds and `dv = v1 - v0`.

| From | To | Loss |
|---|---|---|
| CSS or Lottie timing `(x1, y1, x2, y2)` | `cubic_bezier` as it is, or `value_bezier` with `leave = y1 * dv`, `arrive = (y2 - 1) * dv` | none |
| `value_bezier` | CSS: `y1 = leave / dv`, `y2 = 1 + arrive / dv` | impossible when `dv = 0` |
| Unweighted tangents `out`, `in` in value per second (Unity, Unreal, Maya) | `leave = out * D / 3`, `arrive = -in * D / 3`, no `x1`, `x2` (`curveFromSlopes`) | none |
| Weighted tangents with weights `w_out`, `w_in` | `x1 = w_out`, `leave = out * w_out * D`; `x2 = 1 - w_in`, `arrive = -in * w_in * D` | none |
| glTF `CUBICSPLINE` | as unweighted tangents, with the out-tangent of the first key and the in-tangent of the second | none |
| Handle points `(T, v)` in time and value (Blender, Maya) | `x1 = (T_out - T0) / D`, `leave = v_out - v0`; `x2 = (T_in - T0) / D`, `arrive = v_in - v1` (`curveFromHandlePoints`) | a handle that would run time backwards is shortened along its direction first (`containCurve`) |
| Lottie hold (`h: 1`) | `hold` | none |
| Lottie `to`, `ti` | the position keyframe's `out_tangent` and the next one's `in_tangent` | none |
| Lottie split position, per-dimension handles | `split`, one animated number per component | none |
| `loopOut("cycle")`, `("pingpong")`, `("offset")`, `("continue")` | `after`: `repeat`, `ping_pong`, `repeat_offset`, `linear` (and `loopIn` as `before`) | a segment count other than all keyframes is not carried |
| CSS `steps()` | `steps` | none |
| CSS `linear()` | `points` | only tables that start at 0, end at 1 and rise in input |
| Penner back, quad, cubic (in, out) | exact `cubic_bezier` with `x1 = 1/3`, `x2 = 2/3` | none |
| Other Penner forms, springs | a `points` table | the tolerance |

## Motion blur

Motion blur is configured by two fields in the project document: `settings.shutter` (project-wide shutter settings) and `motion_blur: true` on a video clip or composition `transform` node.

### Shutter settings (`settings.shutter`)

| Field | Default | Meaning |
| --- | --- | --- |
| `angle_degrees` | `180` | Open shutter duration per frame (`360` is one full frame). |
| `phase_degrees` | `-90` | Offset of the shutter interval start from the frame time (`-90` centers the default `180` degree interval on the frame). |
| `samples` | `16` | Maximum sample count per frame; a power of two from `2` to `64`. |

### Layer behavior

- A video clip or composition `transform` node with `motion_blur: true` averages its transform placements (`position`, `scale`, `rotation_degrees` including `orient`, and `opacity`) at the midpoints of equal sub-intervals of the shutter window, in the project's blend space.
- The placed picture is rendered once at the frame time, so internal motion (video content, shape and text animation, effect parameters) is not blurred.
- Each sample evaluates keyframed transform values at its own sub-frame time, so `steps` and `hold` segments jump at their exact tick inside the interval.
- A `transform` node's shutter interval is one project frame of composition time.
- A layer that does not move during the shutter interval renders identically (byte for byte) to having `motion_blur` off.
- A moving layer uses the smallest power-of-two sample count that is at least the distance in project pixels traveled by its fastest corner over the interval, clamped to `[2, samples]`, so sample count is independent of render resolution.

### Precision and cost

- Samples are accumulated in a single pass and stored once: an 8-bit intermediate renderer matches a half-float renderer within 1 code for the blurred layer itself, and within 10 codes where faint blurred edges composite over a backdrop (similar to any stored soft edge).
- Each sample filters the source picture as an unblurred layer does, so downscaled layers pay their filter taps once per sample on both GPU and CPU renderers.

## Edits

A ripple that removes or opens timeline time moves the keyframes of the buses it reaches and keeps each curve's shape; `docs/host-protocol.md` states the rules under `edit`.
