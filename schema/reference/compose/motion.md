# Motion and parameter forms

Entrances and exits, values that change over a node's time, timing curves, and effect uses.

Generated from `schema/compose-core.v1.schema.json`; see [the set's README](../README.md).

## Motion

An entrance or exit, timed from the node's own start or back from its own end.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `direction` | [`Direction`](#direction)` \| null` | optional |  | Which way a `slide` travels, entering into place and leaving out of it. Default `up`. |
| `distance` | `number \| null` | optional |  | How far a `rise` or `slide` travels, in pixels. Default: the theme's margin. |
| `duration` | `number \| null` | optional |  | Length in seconds; 0 is no motion. Default: the theme's fade length. |
| `easing` | [`EasingChoice`](#easingchoice)` \| null` | optional |  | The timing curve. Default linear. |
| `fade` | `boolean \| null` | optional |  | Whether a `rise`, `slide` or `scale` also fades. Default true. |
| `size` | `number \| null` | optional |  | The size a `scale` enters from or exits to, as a multiple of its own. Default 0. |
| `type` | [`MotionKind`](#motionkind) | required |  | What moves: `fade` (opacity alone), `rise` (a slide up), `slide` (toward `direction`) or `scale` (from `size` times its size). `rise`, `slide` and `scale` fade too unless `fade` is false. |

## MotionKind

What an entrance or exit moves.

| Value | Text |
|---|---|
| `"fade"` | Opacity alone. |
| `"rise"` | A slide up. |
| `"slide"` | A slide toward `direction`. |
| `"scale"` | A change of size about the middle of the node's area, or a picture's own anchor. |

## Direction

A direction of travel on the canvas.

| Value | Text |
|---|---|
| `"up"` | Toward the top. |
| `"down"` | Toward the bottom. |
| `"left"` | Toward the left. |
| `"right"` | Toward the right. |

## Inset

Space kept clear inside an area.

| Form | Limits | Text |
|---|---|---|
| `number` |  | The same on every side. |
| `[number, number, number, number]` |  | `[top, right, bottom, left]`. |

## Anim

A value over a node's time: a constant, a ramp from one value to another, or keys. Times are
seconds from the node's start.

Generic: `Anim<T>`, where `T` is one of `number`, `[number, number]`.

| Form | Limits | Text |
|---|---|---|
| [`Ramp`](#ramp)`<T>` |  | From `from` to `to`. |
| [`Keys`](#keys)`<T>` |  | Through keyed values. |
| `T` |  | One value throughout. |

## Ramp

A change from one value to another; before it the value is `from`, after it `to`.

Generic: `Ramp<T>`, where `T` is one of `number`, `[number, number]`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | When it starts. Default 0. |
| `duration` | `number \| null` | optional |  | How long it lasts. Default: to the node's end. |
| `ease` | [`EasingChoice`](#easingchoice)` \| null` | optional |  | The timing curve. Default linear. |
| `from` | `T` | required |  | The value at the start. |
| `to` | `T` | required |  | The value at the end. |

## Keys

Values at times; the value holds before the first and after the last.

Generic: `Keys<T>`, where `T` is one of `number`, `[number, number]`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `after` | [`Extrapolation`](../project/animation.md#extrapolation)` \| null` | optional |  | What the value does after the last key. |
| `before` | [`Extrapolation`](../project/animation.md#extrapolation)` \| null` | optional |  | What the value does before the first key: `hold` (the default), `linear`, `repeat`, `repeat_offset` or `ping_pong`. |
| `keys` | [`Key`](#key)`<T>[]` | required |  | The keys, in increasing time; at least one. |

## Key

One keyed value.

Generic: `Key<T>`, where `T` is one of `number`, `[number, number]`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `ease` | [`EasingChoice`](#easingchoice)` \| null` | optional |  | The timing curve to the next key. Default linear. |
| `t` | `number` | required |  | Seconds from the node's start. |
| `v` | `T` | required |  | The value. |

## EasingChoice

A timing curve: a name, a CSS easing function, a spring or a project easing object.

| Form | Limits | Text |
|---|---|---|
| `string` |  | A name or a CSS easing function. The names are `linear`, `ease`, `ease-in`, `ease-out`, `ease-in-out`, `step-start`, `step-end`, and `ease-in-`, `ease-out-` or `ease-in-out-` before `sine`, `quad`, `cubic`, `quart`, `quint`, `expo`, `circ`, `back`, `elastic` or `bounce`. The functions are `cubic-bezier(x1, y1, x2, y2)`, `steps(count)`, `steps(count, position)` with a CSS position word, and `linear(...)` whose points start at 0, end at 1 and rise in input. |
| [`SpringChoice`](#springchoice) |  | A spring. |
| [`Easing`](../project/animation.md#easing) |  | A project easing. |

## SpringChoice

A mass on a damped spring, released toward its target. The easing is the spring's motion
over the time it takes to stay within a thousandth of the target; an entrance or exit
without a `duration` lasts that long.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `damping` | `number` | required |  | The damping coefficient, above 0. |
| `mass` | `number \| null` | optional |  | The mass, above 0. Default 1. |
| `stiffness` | `number` | required |  | The spring constant, above 0. |
| `type` | [`SpringKind`](#springkind) | required |  | `spring`. |
| `velocity` | `number \| null` | optional |  | The velocity at the start, in distances to the target per second. Default 0. |

## SpringKind

The tag of a `SpringChoice`.

| Value | Text |
|---|---|
| `"spring"` | A spring. |

## EffectUse

One effect: a built-in by its short name, or any effect by its full id, with its parameters by name. A parameter is a constant, a ramp or keys; a named image input is a node.

A built-in effect is written by its short name as `effect`, with its parameters and image inputs by name, as [the built-in effects](../effects/effects.md) list them (67 of them). A parameter takes a value of its type, or an [`EffectRamp`](#effectramp) or [`EffectKeys`](#effectkeys) of that type; an image input takes a [`Node`](spec.md#node).

Any other effect, by its full id:

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `effect` | `string` | required | pattern `^[^.]+\..+$` | The full id, with its dots. |
| `version` | `integer` | optional | >= 1 | The version the id names. Default 1. |

Other fields are allowed.

## GeneratorUse

One generator: a built-in by its short name, or any generator by its full id, with its parameters by name. A parameter is a constant, a ramp or keys.

A built-in generator is written by its short name as `effect`, with its parameters by name, as [the built-in generators](../effects/generators.md) list them (5 of them). A parameter takes a value of its type, or an [`EffectRamp`](#effectramp) or [`EffectKeys`](#effectkeys) of that type.

Any other generator, by its full id:

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `effect` | `string` | required | pattern `^[^.]+\..+$` | The full id, with its dots. |
| `version` | `integer` | optional | >= 1 | The version the id names. Default 1. |

Other fields are allowed.

## EffectRamp

A change from `from` to `to` over the node's time.

Generic: `EffectRamp<T>`, where `T` is one of `boolean`, `string`, [`Rgba`](../project/animation.md#rgba), `number`, `[number, number]`, `[number, number, number, number]`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | optional | >= 0 | When it starts, in seconds from the node's start. Default 0. |
| `duration` | `number` | optional | >= 0 | How long it lasts, in seconds. Default: to the node's end. |
| `ease` | [`EasingChoice`](#easingchoice) | optional |  | The timing curve. Default linear. |
| `from` | `T` | required |  | The value at the start. |
| `to` | `T` | required |  | The value at the end. |

## EffectKeys

Values at seconds from the node's start.

Generic: `EffectKeys<T>`, where `T` is one of `boolean`, `string`, [`Rgba`](../project/animation.md#rgba), `number`, `[number, number]`, `[number, number, number, number]`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `after` | [`Extrapolation`](../project/animation.md#extrapolation) | optional |  | What the value does after the last key. Default `hold`. |
| `before` | [`Extrapolation`](../project/animation.md#extrapolation) | optional |  | What the value does before the first key. Default `hold`. |
| `keys` | `object[]` | required | items >= 1 | The keys, in increasing time; at least one. |
| `keys[].ease` | [`EasingChoice`](#easingchoice) | optional |  | The timing curve to the next key. Default linear. |
| `keys[].t` | `number` | required | >= 0 | Seconds from the node's start. |
| `keys[].v` | `T` | required |  | The value. |
