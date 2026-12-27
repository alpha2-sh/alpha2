import { BUILTIN_EFFECT_RULES } from "../generated/builtin-effects.js";
import {
  MAX_EFFECT_INPUTS,
  MAX_ID_BYTES,
} from "../generated/project-schema.js";
import {
  animationValues,
  finiteNumber,
  isRecord,
  positiveInteger,
  splitChannels,
  text,
  validScalarAnimation,
  exceedsBytes,
} from "./primitives.js";

function validEffectValue(value: unknown): boolean {
  if (!isRecord(value)) return false;
  switch (value.type) {
    case "float":
      return finiteNumber(value.value);
    case "vec2":
      return (
        Array.isArray(value.value) &&
        value.value.length === 2 &&
        value.value.every(finiteNumber)
      );
    case "vec4":
      return (
        Array.isArray(value.value) &&
        value.value.length === 4 &&
        value.value.every(finiteNumber)
      );
    case "color":
      return (
        Array.isArray(value.value) &&
        value.value.length === 4 &&
        value.value.every(
          (component) =>
            finiteNumber(component) && component >= 0 && component <= 1,
        )
      );
    case "enum":
      return (
        typeof value.value === "number" &&
        Number.isInteger(value.value) &&
        value.value >= 0
      );
    case "bool":
      return typeof value.value === "boolean";
    default:
      return false;
  }
}

// All values share one type, and `enum` and `bool` keyframes must hold.
export function validEffectParam(param: unknown): boolean {
  if (isRecord(param) && param.mode === "data") return true;
  const channels = splitChannels(param);
  if (channels !== undefined)
    return (
      (channels.length === 2 || channels.length === 4) &&
      channels.every((channel) => validScalarAnimation(channel))
    );
  const values = animationValues<unknown>(param);
  if (values === undefined || !values.every(validEffectValue)) return false;
  const types = new Set(
    values.map((value) => (value as { readonly type: string }).type),
  );
  if (types.size !== 1) return false;
  if (!isRecord(param) || param.mode !== "keyframes") return true;
  const [type] = types;
  return (
    type === "float" ||
    type === "vec2" ||
    type === "vec4" ||
    type === "color" ||
    (param.keyframes as readonly Record<string, unknown>[]).every(
      (keyframe) =>
        isRecord(keyframe.interpolation) &&
        keyframe.interpolation.type === "hold",
    )
  );
}

const EFFECT_BINDING_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** Mirrors `alpha2_model`'s rule for the name of a parameter, resource or named input. */
export function validBindingName(name: string): boolean {
  return name.length <= MAX_ID_BYTES && EFFECT_BINDING_NAME.test(name);
}

export function validClipEffect(effect: unknown): boolean {
  if (!isRecord(effect)) return false;
  const params = effect.params;
  if (params !== undefined && !isRecord(params)) return false;
  const resources = effect.resources;
  if (resources !== undefined && !isRecord(resources)) return false;
  return (
    text(effect.id).length > 0 &&
    !exceedsBytes(text(effect.id), MAX_ID_BYTES) &&
    positiveInteger(effect.version) &&
    Object.entries(params ?? {}).every(
      ([name, value]) => validBindingName(name) && validEffectParam(value),
    ) &&
    Object.entries(resources ?? {}).every(
      ([name, id]) => validBindingName(name) && text(id).length > 0,
    )
  );
}

/**
 * What validation reads of a built-in effect, transition or generator, generated from its
 * definition.
 */
export interface BuiltinEffectRules {
  readonly version: number;
  readonly kind: "effect" | "transition" | "generator";
  readonly inputs: readonly string[];
  readonly resources: readonly string[];
  readonly params: Readonly<
    Record<
      string,
      {
        readonly type: string;
        readonly min?: number;
        readonly max?: number;
        readonly choices?: number;
      }
    >
  >;
}

/** Ids under this prefix must name a built-in. Mirrors `alpha2_model::BUILTIN_EFFECT_PREFIX`. */
const BUILTIN_EFFECT_PREFIX = "alpha2.";

export function builtinRules(id: string): BuiltinEffectRules | undefined {
  return Object.hasOwn(BUILTIN_EFFECT_RULES, id)
    ? BUILTIN_EFFECT_RULES[id]
    : undefined;
}

/** A group control that sets a built-in effect's parameter. */
export interface BuiltinControl {
  readonly effect: string;
  readonly param: string;
  readonly rule: BuiltinEffectRules["params"][string];
}

/** Each control of `composition` that sets a built-in parameter, by name; the first of a name. */
export function builtinControlTargets(
  composition: Record<string, unknown>,
): ReadonlyMap<string, BuiltinControl> {
  const nodes = new Map<string, unknown>();
  for (const node of Array.isArray(composition.nodes)
    ? composition.nodes
    : []) {
    if (isRecord(node) && !nodes.has(text(node.id))) {
      nodes.set(text(node.id), node);
    }
  }
  const found = new Map<string, BuiltinControl>();
  const seen = new Set<string>();
  for (const control of Array.isArray(composition.controls)
    ? composition.controls
    : []) {
    if (!isRecord(control) || seen.has(text(control.name))) continue;
    seen.add(text(control.name));
    const node = nodes.get(text(control.node));
    const effect =
      isRecord(node) && isRecord(node.op) ? node.op.effect : undefined;
    if (!isRecord(effect)) continue;
    const param = text(control.param);
    const rule = builtinParamRule(text(effect.id), param);
    if (rule)
      found.set(text(control.name), { effect: text(effect.id), param, rule });
  }
  return found;
}

export function builtinParamRule(
  id: string,
  name: string,
): BuiltinEffectRules["params"][string] | undefined {
  const rules = builtinRules(id);
  return rules && Object.hasOwn(rules.params, name)
    ? rules.params[name]
    : undefined;
}

export function acceptsBuiltinParam(
  param: BuiltinEffectRules["params"][string],
  animation: unknown,
): boolean {
  if (isRecord(animation) && animation.mode === "data") {
    return param.type === "float" || param.type === "vec2";
  }
  const scalar = (value: unknown): boolean =>
    finiteNumber(value) &&
    (param.min === undefined || Math.fround(value) >= param.min) &&
    (param.max === undefined || Math.fround(value) <= param.max);
  const channels = splitChannels(animation);
  if (channels !== undefined)
    return (
      channels.length ===
        (param.type === "vec2" ? 2 : param.type === "vec4" ? 4 : -1) &&
      channels.every((channel) =>
        (animationValues<unknown>(channel) ?? []).every(scalar),
      )
    );
  const values = animationValues<unknown>(animation) ?? [];
  return values.every((held) => {
    if (!isRecord(held) || held.type !== param.type) return false;
    const value = held.value;
    switch (param.type) {
      case "float":
        return scalar(value);
      case "vec2":
      case "vec4":
        return Array.isArray(value) && value.every(scalar);
      case "color":
        return (
          Array.isArray(value) &&
          value.every(
            (part) =>
              finiteNumber(part) &&
              Math.fround(part) >= 0 &&
              Math.fround(part) <= 1,
          )
        );
      case "enum":
        return (
          Number.isInteger(value) &&
          (value as number) >= 0 &&
          (value as number) < (param.choices ?? 0)
        );
      default:
        return true;
    }
  });
}

/** How `effect`, used as `kind`, fails its built-in definition, worded as the model words it. */
export function builtinEffectProblem(
  effect: unknown,
  kind: BuiltinEffectRules["kind"],
  inputs: unknown,
): string | undefined {
  if (!isRecord(effect)) return undefined;
  const id = text(effect.id);
  if (!id.startsWith(BUILTIN_EFFECT_PREFIX)) return undefined;
  const rules = builtinRules(id);
  if (rules === undefined) return "is not a built-in";
  if (effect.version !== rules.version) return `needs version ${rules.version}`;
  if (rules.kind !== kind) return "is used as the wrong kind";
  const params = isRecord(effect.params) ? effect.params : {};
  // The model reads parameters in name order.
  for (const name of Object.keys(params).sort()) {
    const param = Object.hasOwn(rules.params, name)
      ? rules.params[name]
      : undefined;
    if (param === undefined) return `has no parameter ${name}`;
    if (!acceptsBuiltinParam(param, params[name])) {
      return `has a parameter ${name} of the wrong type or out of range`;
    }
  }
  const declared = (names: readonly string[], used: unknown): boolean => {
    const keys = Object.keys(isRecord(used) ? used : {});
    return (
      keys.length === names.length && keys.every((key) => names.includes(key))
    );
  };
  if (!declared(rules.inputs, inputs)) {
    return "does not get exactly its declared inputs";
  }
  if (!declared(rules.resources, effect.resources)) {
    return "does not get exactly its declared resources";
  }
  return undefined;
}

export function validEffectInputs(inputs: unknown): boolean {
  return validNamedInputs(inputs, MAX_EFFECT_INPUTS);
}

export function validNamedInputs(inputs: unknown, most: number): boolean {
  if (inputs === undefined) return true;
  if (!isRecord(inputs)) return false;
  const names = Object.keys(inputs);
  return names.length <= most && names.every((name) => validBindingName(name));
}
