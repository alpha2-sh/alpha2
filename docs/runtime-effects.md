# Runtime effects

A runtime effect is an effect, transition or generator a host registers at run time as WGSL, beside the built-in ones of [`schema/effects.v1.json`](../schema/effects.v1.json). A project names it as it names a built-in, by `id` and `version` in a [`ClipEffect`](../schema/reference/project/effects.md#clipeffect). The definition travels in the `effects` list of a host request ([Host protocol](host-protocol.md)), as an `EffectDefinition` of `alpha2/effects` in the browser and Node.js packages, or as an `EffectDef` of `alpha2-render` in Rust. Runtime effects draw on the GPU only: the CPU renderer refuses a project that draws one, with `EFFECT_ERROR`.

Many looks need no runtime effect: [Recipes](recipes/README.md) builds color grades, lighting, skin smoothing, stylized looks, wipes and band offsets from built-in effects and composition nodes, which draw on both renderers.

## The definition

| Field | Meaning |
|---|---|
| `id`, `version` | The identity a project names. Ids under `alpha2.` belong to the built-ins. |
| `kind` | `effect`, `transition` or `generator`: which function the body defines (below). |
| `params` | The parameters, in order, each `{ name, type, default, min?, max?, step?, unit, enumValues? }`. |
| `inputs` | For an `effect`, up to 8 extra images by name; an effect node connects them under `inputs`. |
| `resources` | Tables the body samples, by name; `kind` `lut3d` is a 3D lookup table loaded from a `.cube` file. A table is refused when an RGB sample lies outside the half-float range (magnitude 65504) or a channel's domain span is not finite or is below `1.17549435e-38`. |
| `wgslBody` | The WGSL the engine wraps into a shader, at most 32 KiB. |
| `tierMin` | `a` for an effect that needs a full WebGPU adapter; `b` (the default) runs on a downlevel one too. |
| `license` | The terms the author ships the body under. |

## The body

The body defines one function:

| `kind` | Function | Draws |
|---|---|---|
| `effect` | `fn effect(uv: vec2f, src: vec4f) -> vec4f` | one picture from its input; `src` is the input at `uv` |
| `transition` | `fn transition(uv: vec2f) -> vec4f` | the cut between `from_color(uv)` and `to_color(uv)` at `progress()` |
| `generator` | `fn generate(uv: vec2f) -> vec4f` | a whole picture from no input |

`uv` is `(0, 0)` at the top-left corner of the output and `(1, 1)` at the bottom-right; y grows downward. Every color a body reads and returns is premultiplied by alpha and sRGB-encoded, components in `0..=1`. A transition's function is called only strictly between progress 0 and 1; at the ends the outgoing and the incoming picture are drawn as they are.

These functions are defined for every body:

| Function | Returns |
|---|---|
| `sample_src(uv: vec2f) -> vec4f` | The input picture at `uv`, filtered, clamped at the edges. In a transition, the outgoing picture. |
| `from_color(uv: vec2f) -> vec4f`, `to_color(uv: vec2f) -> vec4f` | The outgoing and the incoming picture of a transition. |
| `sample_<input>(uv: vec2f) -> vec4f`, `size_<input>() -> vec2f` | An extra image an effect declares under `inputs`, and its size in texels. |
| `sample_<resource>(rgb: vec3f) -> vec3f` | A `lut3d` resource applied to a color, interpolated. |
| `time() -> f32` | The time the parameters are sampled at, in seconds: composition time for an effect or transition node, timeline time for a timeline transition, picture time for a generator. Its `f32` loses frame precision after about 73 hours. |
| `time_ticks() -> vec2u` | The same time exactly, in ticks (120,000 a second), as a 64-bit two's complement count split into two words, low first. |
| `resolution() -> vec2f` | The size of the output in pixels. |
| `ratio() -> f32` | The output's width over its height. |
| `progress() -> f32` | A transition's progress, in `0..=1`. |
| `render_scale() -> f32` | The render size over the project size on the shorter side: 1 at the project's size, 0.5 for a half-scale preview. A length in project pixels times it is a length in output pixels. `render_scale_fixed() -> u32` is the same in 16.16 fixed point. |
| `max_filter_samples() -> f32` | How many samples a filter should take at most for the requested quality. |

A body that never names `time`, `time_ticks` or `runtime` cannot read the time, so its result is reused across frames while its inputs and parameters stay the same. Names starting with `alpha2_` are reserved.

## Parameters

A body reads its parameters as `params.<name>`:

| `type` | WGSL | Value |
|---|---|---|
| `float` | `f32` | one number |
| `vec2` | `vec2f` | two numbers, `[x, y]` |
| `vec4` | `vec4f` | four independent numbers, such as per-channel thresholds |
| `color` | `vec4f` | straight (not premultiplied) sRGB-encoded RGBA, as written in the project, each in `0..=1` |
| `enum` | `u32` | the index of one of `enumValues` |
| `bool` | `u32` | 1 for true, 0 for false |

`min` and `max` bound every component of a `float`, `vec2` or `vec4`: a value a project writes outside them is an error, and keyframes that overshoot between keys are clamped to them. `unit` (`normalized`, `degrees`, `color`, `enum` or `bool`) and `step` tell an editor how to show the value. `float`, `vec2`, `vec4` and `color` keyframes interpolate; `enum` and `bool` keyframes hold. A subnormal float component (magnitude below `1.17549435e-38`) and a subnormal transition progress act as 0 on every renderer.

## Limits

Registration refuses a body over 32 KiB, code (outside comments) that is not ASCII, `loop` and `while`, directives (`enable`, `requires`, `diagnostic`), storage, atomics and bindings of its own, recursion, and a statement with more than 256 operators. Every `for` loop of one invocation spends one shared budget of 1024 iterations and stops when it runs out. One invocation may run at most 8192 function bodies (a call inside a loop counts for every iteration it may run) and cost at most 1,048,576 units, counted as 4 a texture read, 2 a transcendental call and 1 any other operator. A failed registration answers `EFFECT_ERROR` with the reason; a compiler's message starts with `line:column:`, counted from the first line of the body.

Some DirectX 12 GPUs refuse an expression that combines nothing but literals chosen at run time, such as `select(-1.0, 1.0, a) * select(1.0, -1.0, b)`, because it is evaluated in double precision; a suffix (`1.0f`) does not change that. Bind each choice with `let` first: `let side = select(-1.0, 1.0, a);`.

## Example: an effect that moves with time

A pulse that brightens the picture and back, `rate` times a second:

```wgsl
fn effect(uv: vec2f, src: vec4f) -> vec4f {
    let wave = 0.5 + 0.5 * sin(6.2831853 * params.rate * time());
    let lift = 1.0 + params.strength * wave;
    return vec4f(min(src.rgb * lift, vec3f(src.a)), src.a);
}
```

The definition, as a host request's `effects` entry:

```json
{
  "id": "example.pulse",
  "version": 1,
  "kind": "effect",
  "params": [
    { "name": "strength", "type": "float", "default": 0.3, "min": 0, "max": 1, "unit": "normalized" },
    { "name": "rate", "type": "float", "default": 1, "min": 0, "max": 10, "unit": "normalized" }
  ],
  "wgslBody": "fn effect(uv: vec2f, src: vec4f) -> vec4f {\n    let wave = 0.5 + 0.5 * sin(6.2831853 * params.rate * time());\n    let lift = 1.0 + params.strength * wave;\n    return vec4f(min(src.rgb * lift, vec3f(src.a)), src.a);\n}\n"
}
```

A composition node that applies it to its `clip` node twice a second:

```json
{
  "id": "pulse",
  "op": {
    "type": "effect",
    "input": "clip",
    "effect": {
      "id": "example.pulse",
      "version": 1,
      "params": { "rate": { "mode": "constant", "value": { "type": "float", "value": 2 } } }
    }
  }
}
```

The body reads the time itself, so no keyframe per frame is needed. A value the body does not compute from the time, such as `strength` here, is keyframed like a built-in's parameter.
