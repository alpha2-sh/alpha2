// Data sets and the places that bind to them, mirroring `alpha2-model`'s `data` and `data_places`.

import {
  MAX_CAPTION_NAME_BYTES,
  MAX_DATA_CHANNELS,
  MAX_DATA_COORDINATE,
  MAX_DATA_ID_BYTES,
  MAX_DATA_INTERVALS,
  MAX_DATA_LABEL_BYTES,
  MAX_DATA_ROTATION_DEGREES,
  MAX_DATA_SCALAR,
  MAX_DATA_SCALE,
  MAX_DATA_SETS,
  MAX_DATA_VALUES,
  MAX_DATA_WORDS,
  MAX_FOLLOW_DEPTH,
  MAX_SUPPLIED_FILES,
  MAX_SUPPLIED_NAME_BYTES,
} from "./generated/project-schema.js";
import { BUILTIN_EFFECT_RULES } from "./generated/builtin-effects.js";
import { PROJECT_SHAPE } from "./generated/project-shape.js";

type Json = Record<string, unknown>;

/** Which clock a place's keyframes are on. */
type Clock =
  | { readonly kind: "timeline" }
  | { readonly kind: "composition"; readonly composition: Json }
  | { readonly kind: "picture" };

/** The value type a binding sits on; `param` carries a built-in parameter's type, if known. */
type Slot =
  | { readonly kind: "point" | "vec2" | "scalar" | "vertex" | "other" }
  | { readonly kind: "param"; readonly type: string | undefined };

/** The type of a built-in effect's parameter, or `undefined` for a host effect. */
export type ParamType = (effectId: string, name: string) => string | undefined;

const encoder = new TextEncoder();

function isRecord(value: unknown): value is Json {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function bytes(text: string): number {
  return encoder.encode(text).length;
}

/** Whether `a` sorts before `b` by UTF-8 bytes, as Rust compares strings. */
function bytesBefore(a: string, b: string): boolean {
  const left = encoder.encode(a);
  const right = encoder.encode(b);
  for (let index = 0; index < Math.min(left.length, right.length); index++)
    if (left[index] !== right[index]) return left[index] < right[index];
  return left.length < right.length;
}

function finite(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function isData(value: unknown): value is Json {
  return isRecord(value) && value.mode === "data";
}

function arityOf(kind: unknown): number | undefined {
  return kind === "points"
    ? 2
    : kind === "scalars"
      ? 1
      : kind === "similarity"
        ? 4
        : undefined;
}

/** Mirrors `value_in_bounds`. */
function inBounds(kind: unknown, component: number, value: unknown): boolean {
  if (!finite(value)) return false;
  const v = Math.fround(value);
  if (kind === "points") return Math.abs(v) <= MAX_DATA_COORDINATE;
  if (kind === "similarity") {
    if (component < 2) return Math.abs(v) <= MAX_DATA_COORDINATE;
    if (component === 2) return Math.abs(v) <= MAX_DATA_ROTATION_DEGREES;
    return v > 0 && v <= MAX_DATA_SCALE;
  }
  return Math.abs(v) <= MAX_DATA_SCALAR;
}

function label(text: unknown): boolean {
  return typeof text === "string" && bytes(text) <= MAX_DATA_LABEL_BYTES;
}

function speakerName(text: unknown): boolean {
  return (
    typeof text === "string" &&
    text.length > 0 &&
    bytes(text) <= MAX_CAPTION_NAME_BYTES
  );
}

const isSha256 = (value: unknown): boolean =>
  typeof value === "string" && /^[0-9a-f]{64}$/.test(value);

/** Mirrors `MadeByPlugin::is_valid`. */
export function validMadeByPlugin(plugin: unknown): boolean {
  if (
    !isRecord(plugin) ||
    typeof plugin.version !== "string" ||
    plugin.version.length === 0 ||
    !isSha256(plugin.artifact_sha256) ||
    !isSha256(plugin.manifest_sha256)
  )
    return false;
  const supplied = plugin.supplied ?? [];
  if (!Array.isArray(supplied) || supplied.length > MAX_SUPPLIED_FILES)
    return false;
  let previous: string | undefined;
  for (const file of supplied as unknown[]) {
    if (
      !isRecord(file) ||
      typeof file.name !== "string" ||
      file.name.length === 0 ||
      bytes(file.name) > MAX_SUPPLIED_NAME_BYTES ||
      !isSha256(file.sha256) ||
      (previous !== undefined && !bytesBefore(previous, file.name))
    )
      return false;
    previous = file.name;
  }
  return true;
}

/** Mirrors `DataSet::check`. */
function setProblem(
  set: Json,
  validFingerprint: (fingerprint: unknown) => boolean,
): string | undefined {
  const id = String(set.id);
  if (bytes(id) > MAX_DATA_ID_BYTES)
    return `has an id over ${MAX_DATA_ID_BYTES} bytes`;
  const madeBy = set.made_by;
  if (isRecord(madeBy)) {
    const plugin = madeBy.plugin;
    const pluginOk = plugin == null || validMadeByPlugin(plugin);
    if (madeBy.extractor === "" || !pluginOk) return "has an invalid made_by";
  }
  const anchor = isRecord(set.anchor) ? set.anchor : {};
  if (set.made_from != null) {
    if (anchor.type === "timeline") return "has an invalid made_from.anchor";
    if (!validFingerprint(set.made_from)) return "has an invalid made_from";
  }
  const timeProblem = (time: unknown): string | undefined =>
    typeof time !== "number" || time < 0 ? "has a negative time" : undefined;
  const kind = set.kind;
  const arity = arityOf(kind);
  if (arity !== undefined) {
    const channels =
      kind === "similarity"
        ? [""]
        : Array.isArray(set.channels)
          ? set.channels
          : [];
    if (kind !== "similarity") {
      if (channels.length === 0 || channels.length > MAX_DATA_CHANNELS)
        return `needs 1 to ${MAX_DATA_CHANNELS} channels`;
      const seen = new Set<unknown>();
      for (const name of channels) {
        if (
          typeof name !== "string" ||
          name.length === 0 ||
          !label(name) ||
          seen.has(name)
        )
          return "has an empty, overlong or repeated channel name";
        seen.add(name);
      }
    }
    const times = Array.isArray(set.times) ? (set.times as unknown[]) : [];
    const values = Array.isArray(set.values) ? (set.values as unknown[]) : [];
    if (values.length > MAX_DATA_VALUES)
      return `has more than ${MAX_DATA_VALUES} values`;
    if (values.length !== times.length * channels.length * arity)
      return "does not have times * channels * arity values";
    for (const [index, time] of times.entries()) {
      if (index > 0 && (times[index - 1] as number) >= (time as number))
        return "has times that are not strictly ascending";
      const problem = timeProblem(time);
      if (problem) return problem;
    }
    for (let group = 0; group * arity < values.length; group += 1) {
      const lost = values[group * arity] === null;
      for (let component = 0; component < arity; component += 1) {
        const index = group * arity + component;
        const value = values[index];
        const ok =
          value === null ? lost : !lost && inBounds(kind, component, value);
        if (!ok) return `has an invalid value at values[${index}]`;
      }
    }
    return undefined;
  }
  const words = kind === "words";
  const items = (words ? set.words : set.intervals) as unknown[] | undefined;
  const list = Array.isArray(items) ? items : [];
  if (list.length > (words ? MAX_DATA_WORDS : MAX_DATA_INTERVALS))
    return `has more than ${MAX_DATA_WORDS} words or ${MAX_DATA_INTERVALS} intervals`;
  for (const [index, item] of list.entries()) {
    if (!isRecord(item)) return `has an invalid item at [${index}]`;
    const start = item.start as number;
    const end = item.end as number;
    const before = index > 0 ? (list[index - 1] as Json) : undefined;
    const ordered =
      before === undefined ||
      (before.start as number) < start ||
      ((before.start as number) === start && (before.end as number) <= end);
    const own = words
      ? start >= 0 &&
        start < end &&
        typeof item.text === "string" &&
        item.text.length > 0 &&
        label(item.text) &&
        (item.speaker == null || speakerName(item.speaker))
      : start >= 0 &&
        start <= end &&
        (item.label == null || label(item.label)) &&
        (item.score == null || inBounds("scalars", 0, item.score));
    if (!own || !ordered) return `has an invalid item at [${index}]`;
    const problem = timeProblem(start) ?? timeProblem(end);
    if (problem) return problem;
  }
  return undefined;
}

/** Every `{ mode: "data" }` value under `node`, with its path, for places that refuse data. */
function bindingsUnder(
  node: unknown,
  at: string,
  found: [string, Json][],
): void {
  if (Array.isArray(node)) {
    node.forEach((item, index) =>
      bindingsUnder(item, `${at}[${index}]`, found),
    );
    return;
  }
  if (!isRecord(node)) return;
  if (isData(node)) {
    found.push([at, node]);
    return;
  }
  for (const [key, value] of Object.entries(node)) {
    bindingsUnder(value, at ? `${at}.${key}` : key, found);
  }
}

function generatorBindings(
  generator: unknown,
  at: string,
  paramType: ParamType,
  found: [string, Json, Slot][],
): void {
  if (
    isRecord(generator) &&
    generator.type === "effect" &&
    isRecord(generator.effect)
  ) {
    const effect = generator.effect;
    const params = isRecord(effect.params) ? effect.params : {};
    const prefix = at ? `${at}.effect.params` : "effect.params";
    for (const name of Object.keys(params).sort()) {
      const value = params[name];
      if (isData(value))
        found.push([
          `${prefix}.${name}`,
          value,
          { kind: "param", type: paramType(String(effect.id), name) },
        ]);
      found.push(...channelBindings(value, `${prefix}.${name}`));
    }
    return;
  }
  const nested: [string, Json][] = [];
  bindingsUnder(generator, at, nested);
  for (const [path, binding] of nested)
    if (Array.isArray(binding.channels))
      found.push(...vertexBindings(binding, path));
    else found.push([path, binding, { kind: "scalar" }]);
}

function slotOf(kind: "point" | "vec2" | "scalar"): Slot {
  return { kind };
}

function channelBindings(value: unknown, at: string): [string, Json, Slot][] {
  if (isRecord(value) && value.mode === "path")
    return isData(value.distance)
      ? [[`${at}.distance`, value.distance, slotOf("scalar")]]
      : [];
  if (
    !isRecord(value) ||
    value.mode !== "split" ||
    !Array.isArray(value.channels)
  )
    return [];
  return value.channels.flatMap(
    (channel: unknown, index): [string, Json, Slot][] =>
      isData(channel)
        ? [[`${at}.channels[${index}]`, channel, slotOf("scalar")]]
        : [],
  );
}

/** Mirrors `PathBinding::vertex`. */
function vertexBindings(path: Json, at: string): [string, Json, Slot][] {
  const channels = Array.isArray(path.channels) ? path.channels : [];
  return (channels as unknown[]).map((channel): [string, Json, Slot] => {
    const { channels: _channels, closed: _closed, ...binding } = path;
    return [at, { ...binding, channel }, { kind: "vertex" }];
  });
}

/** Each data binding of a clip mask or composition shape mask's geometry and feather. */
function maskBindings(
  masks: unknown,
  prefix: string,
  found: [string, Json, Slot][],
): void {
  if (!Array.isArray(masks)) return;
  masks.forEach((mask: unknown, index) => {
    if (!isRecord(mask)) return;
    const at = `${prefix}masks[${index}]`;
    const shape = isRecord(mask.shape) ? mask.shape : {};
    for (const [field, value] of Object.entries(shape)) {
      found.push(...channelBindings(value, `${at}.shape.${field}`));
      if (!isData(value)) continue;
      if (field === "path") {
        found.push(...vertexBindings(value, `${at}.shape.path`));
        continue;
      }
      const kind =
        field === "center" ? "point" : field === "size" ? "vec2" : "scalar";
      found.push([`${at}.shape.${field}`, value, slotOf(kind)]);
    }
    if (isData(mask.feather))
      found.push([`${at}.feather`, mask.feather, slotOf("scalar")]);
  });
}

/** Each data binding of a visual (a clip's, or a transform node's). */
function visualBindings(
  visual: unknown,
  prefix: string,
  found: [string, Json, Slot][],
): void {
  if (!isRecord(visual)) return;
  const fields: [string, "point" | "vec2" | "scalar"][] = [
    ["position", "point"],
    ["scale", "vec2"],
    ["rotation_degrees", "scalar"],
    ["opacity", "scalar"],
  ];
  for (const [field, kind] of fields) {
    const value = visual[field];
    if (isData(value)) found.push([`${prefix}.${field}`, value, slotOf(kind)]);
    found.push(...channelBindings(value, `${prefix}.${field}`));
  }
}

interface Follow {
  readonly follower: string;
  readonly via: string;
  readonly at: string;
}

/** What holds a data reference. */
export type DataOwner =
  | { readonly kind: "clip"; readonly clip: string }
  | { readonly kind: "track"; readonly track: string }
  | {
      readonly kind: "transition";
      readonly track: string;
      readonly from: string;
      readonly to: string;
    }
  | {
      readonly kind: "node";
      readonly composition: string;
      readonly node: string;
    }
  | { readonly kind: "master" }
  | { readonly kind: "bus"; readonly bus: string }
  | { readonly kind: "source"; readonly source: string };

/** One place of a project that reads a data set. */
export interface DataReference {
  /** The data set's id. */
  readonly data: string;
  readonly owner: DataOwner;
  /**
   * The property path in the syntax `bake` targets use: `visual.position`, `masks[0].feather`,
   * `effect.params.radius`, `visual.correction`, or `captions` for a track's caption words.
   */
  readonly property: string;
  /** The clip or composition node a source-anchored binding reads through. */
  readonly via?: { readonly clip: string } | { readonly node: string };
}

/** A reference as the walker finds it, with what checking it needs. */
type Place =
  | {
      readonly use: "binding";
      readonly owner: DataOwner;
      readonly at: string;
      readonly binding: Json;
      readonly clock: Clock;
      readonly slot: Slot;
      readonly follower: string | undefined;
    }
  | {
      readonly use: "correction" | "words";
      readonly owner: DataOwner;
      readonly at: string;
      readonly reference: Json;
    }
  | {
      readonly use: "refused";
      readonly owner: DataOwner;
      readonly at: string;
      readonly problem: string;
    };

function ownerText(owner: DataOwner): string {
  switch (owner.kind) {
    case "clip":
      return `clip ${owner.clip}`;
    case "track":
      return `track ${owner.track}`;
    case "transition":
      return `track ${owner.track} transition ${owner.from} to ${owner.to}`;
    case "node":
      return `composition ${owner.composition} node ${owner.node}`;
    case "master":
      return "the master bus";
    case "bus":
      return `bus ${owner.bus}`;
    case "source":
      return `source ${owner.source}`;
  }
}

/** `reference` as text in the lint path syntax, such as `clip c1 visual.position`. */
export function describeDataReference(reference: DataReference): string {
  return `${ownerText(reference.owner)} ${reference.property}`;
}

/** Visits every binding, correction and caption words reference in `data_places` order. */
function walkPlaces(
  project: Json,
  paramType: ParamType,
  visit: (place: Place) => void,
): void {
  const timeline = isRecord(project.timeline) ? project.timeline : {};
  const tracks = (Array.isArray(timeline.tracks) ? timeline.tracks : []).filter(
    isRecord,
  );
  const timelineClock: Clock = { kind: "timeline" };
  const pictureClock: Clock = { kind: "picture" };
  const scalar: Slot = { kind: "scalar" };
  const visitScalars = (owner: DataOwner, values: [string, unknown][]) => {
    for (const [at, value] of values)
      if (isData(value))
        visit({
          use: "binding",
          owner,
          at,
          binding: value,
          clock: timelineClock,
          slot: scalar,
          follower: undefined,
        });
  };
  const visitBus = (owner: DataOwner, bus: Json, prefix: string) => {
    const sends = (Array.isArray(bus.sends) ? bus.sends : []).map(
      (send: unknown, index): [string, unknown] => [
        `${prefix}sends[${index}].gain`,
        isRecord(send) ? send.gain : undefined,
      ],
    );
    visitScalars(owner, [
      [`${prefix}gain`, bus.gain],
      [`${prefix}pan`, bus.pan],
      ...sends,
      ...audioEffectParams(bus.effects, `${prefix}effects`),
    ]);
  };
  for (const track of tracks) {
    const trackId = String(track.id);
    for (const clip of Array.isArray(track.clips) ? track.clips : []) {
      if (!isRecord(clip)) continue;
      const clipId = String(clip.id);
      const owner: DataOwner = { kind: "clip", clip: clipId };
      const found: [string, Json, Slot][] = [];
      visualBindings(clip.visual, "visual", found);
      maskBindings(clip.masks, "", found);
      const audio = isRecord(clip.audio) ? clip.audio : {};
      for (const field of ["gain", "pan"]) {
        if (isData(audio[field]))
          found.push([`audio.${field}`, audio[field], slotOf("scalar")]);
      }
      for (const [at, binding, slot] of found)
        visit({
          use: "binding",
          owner,
          at,
          binding,
          clock: timelineClock,
          slot,
          follower: clipId,
        });
      visitScalars(owner, audioEffectParams(audio.effects, "audio.effects"));
      const visual = isRecord(clip.visual) ? clip.visual : {};
      if (isRecord(visual.correction))
        visit({
          use: "correction",
          owner,
          at: "visual.correction",
          reference: visual.correction,
        });
    }
    for (const transition of Array.isArray(track.transitions)
      ? track.transitions
      : []) {
      if (!isRecord(transition) || !isRecord(transition.effect)) continue;
      const owner: DataOwner = {
        kind: "transition",
        track: trackId,
        from: String(transition.from_clip),
        to: String(transition.to_clip),
      };
      const params = isRecord(transition.effect.params)
        ? transition.effect.params
        : {};
      for (const [name, value] of Object.entries(params)) {
        for (const [at, binding, slot] of channelBindings(
          value,
          `effect.params.${name}`,
        ))
          visit({
            use: "binding",
            owner,
            at,
            binding,
            clock: timelineClock,
            slot,
            follower: undefined,
          });
        if (!isData(value)) continue;
        visit({
          use: "binding",
          owner,
          at: `effect.params.${name}`,
          binding: value,
          clock: timelineClock,
          slot: {
            kind: "param",
            type: paramType(String(transition.effect.id), name),
          },
          follower: undefined,
        });
      }
    }
    const owner: DataOwner = { kind: "track", track: trackId };
    const audio = isRecord(track.audio) ? track.audio : {};
    visitBus(owner, audio, "audio.");
    if (isRecord(track.captions)) {
      const captions = track.captions;
      const found: [string, Json][] = [];
      bindingsUnder(captions.style, "captions.style", found);
      bindingsUnder(captions.styles, "captions.styles", found);
      for (const [at, binding] of found)
        visit({
          use: "binding",
          owner,
          at,
          binding,
          clock: pictureClock,
          slot: scalar,
          follower: undefined,
        });
      if (isRecord(captions.from_words))
        visit({
          use: "words",
          owner,
          at: "captions.from_words",
          reference: captions.from_words,
        });
    }
  }
  const master = isRecord(project.audio) ? project.audio : {};
  if (isData(master.gain))
    visit({
      use: "binding",
      owner: { kind: "master" },
      at: "audio.gain",
      binding: master.gain,
      clock: timelineClock,
      slot: slotOf("scalar"),
      follower: undefined,
    });
  visitScalars(
    { kind: "master" },
    audioEffectParams(master.effects, "audio.effects"),
  );
  for (const bus of Array.isArray(master.buses) ? master.buses : [])
    if (isRecord(bus)) visitBus({ kind: "bus", bus: String(bus.id) }, bus, "");

  const compositions = new Map<string, Json>();
  for (const composition of Array.isArray(project.compositions)
    ? project.compositions
    : []) {
    if (isRecord(composition))
      compositions.set(String(composition.id), composition);
  }
  for (const composition of compositions.values()) {
    for (const node of Array.isArray(composition.nodes)
      ? composition.nodes
      : []) {
      if (!isRecord(node) || !isRecord(node.op)) continue;
      const op = node.op;
      const owner: DataOwner = {
        kind: "node",
        composition: String(composition.id),
        node: String(node.id),
      };
      const clock: Clock = { kind: "composition", composition };
      const found: [string, Json, Slot][] = [];
      const effectParams = (effect: unknown) => {
        if (!isRecord(effect) || !isRecord(effect.params)) return;
        for (const [name, value] of Object.entries(effect.params)) {
          if (isData(value))
            found.push([
              `effect.params.${name}`,
              value,
              { kind: "param", type: paramType(String(effect.id), name) },
            ]);
          found.push(...channelBindings(value, `effect.params.${name}`));
        }
      };
      switch (op.type) {
        case "effect":
          effectParams(op.effect);
          break;
        case "transition":
          effectParams(op.effect);
          if (isData(op.progress))
            found.push(["progress", op.progress, slotOf("scalar")]);
          break;
        case "transform":
          if (isRecord(op.transform) && op.transform.correction != null)
            visit({
              use: "refused",
              owner,
              at: "transform.correction",
              problem: "has `correction` where it does not apply",
            });
          visualBindings(op.transform, "transform", found);
          break;
        case "merge":
          (Array.isArray(op.layers) ? op.layers : []).forEach(
            (layer: unknown, index) => {
              if (isRecord(layer) && isData(layer.opacity))
                found.push([
                  `layers[${index}].opacity`,
                  layer.opacity,
                  slotOf("scalar"),
                ]);
            },
          );
          break;
        case "key_mix":
          if (isData(op.opacity))
            found.push(["opacity", op.opacity, slotOf("scalar")]);
          break;
        case "shape_mask":
          maskBindings(op.masks, "", found);
          break;
        case "group": {
          const controls = isRecord(op.controls) ? op.controls : {};
          const group = compositions.get(String(op.composition));
          for (const [name, value] of Object.entries(controls)) {
            found.push(...channelBindings(value, `controls.${name}`));
            if (!isData(value)) continue;
            const control = (
              Array.isArray(group?.controls) ? group.controls : []
            ).find(
              (candidate: unknown) =>
                isRecord(candidate) && candidate.name === name,
            ) as Json | undefined;
            const target = (
              Array.isArray(group?.nodes) ? group.nodes : []
            ).find(
              (candidate: unknown) =>
                isRecord(candidate) && candidate.id === control?.node,
            ) as Json | undefined;
            const targetOp = isRecord(target?.op) ? target.op : undefined;
            const type =
              (targetOp?.type === "effect" ||
                targetOp?.type === "transition") &&
              isRecord(targetOp.effect)
                ? paramType(String(targetOp.effect.id), String(control?.param))
                : undefined;
            found.push([`controls.${name}`, value, { kind: "param", type }]);
          }
          break;
        }
        case "generator":
          generatorBindings(op.generator, "generator", paramType, found);
          break;
        default:
          break;
      }
      for (const [at, binding, slot] of found)
        visit({
          use: "binding",
          owner,
          at,
          binding,
          clock: op.type === "generator" ? pictureClock : clock,
          slot,
          follower: undefined,
        });
    }
  }
  for (const source of Array.isArray(project.sources) ? project.sources : []) {
    if (!isRecord(source) || !isRecord(source.generator)) continue;
    const found: [string, Json, Slot][] = [];
    generatorBindings(source.generator, "", paramType, found);
    for (const [at, binding, slot] of found)
      visit({
        use: "binding",
        owner: { kind: "source", source: String(source.id) },
        at,
        binding,
        clock: pictureClock,
        slot,
        follower: undefined,
      });
  }
}

/**
 * Every place of `project` that reads a data set, in document order: bindings, corrections and
 * caption words. References to sets the project lacks are listed too.
 */
export function dataReferences(project: object): DataReference[] {
  const references: DataReference[] = [];
  walkPlaces(
    project as Json,
    () => undefined,
    (place) => {
      if (place.use === "refused") return;
      const reference =
        place.use === "binding" ? place.binding : place.reference;
      const via = place.use === "binding" ? place.binding.via : undefined;
      references.push({
        data: String(reference.data),
        owner: place.owner,
        property: place.use === "words" ? "captions" : place.at,
        ...(isRecord(via) && typeof via.clip === "string"
          ? { via: { clip: via.clip } }
          : isRecord(via) && typeof via.node === "string"
            ? { via: { node: via.node } }
            : {}),
      });
    },
  );
  return references;
}

/** Data sets whose own checks passed. */
const passedSets = new WeakSet<object>();

/**
 * Problems of the project's data sets and of every binding, correction and caption words
 * reference. `validFingerprint` is the validator's own fingerprint check. A set `sealed` reports
 * as unchangeable skips its own checks once it has passed them with the same source duration.
 */
export function dataProblems(
  project: Json,
  paramType: ParamType,
  validFingerprint: (fingerprint: unknown) => boolean,
  sealed: (value: unknown) => boolean = () => false,
): string[] {
  const problems: string[] = [];
  const sets = Array.isArray(project.data) ? (project.data as unknown[]) : [];
  if (sets.length > MAX_DATA_SETS) {
    return [
      `project has ${sets.length} data sets; the maximum is ${MAX_DATA_SETS}`,
    ];
  }
  const sources = new Map<string, Json>();
  for (const source of Array.isArray(project.sources) ? project.sources : []) {
    if (isRecord(source)) sources.set(String(source.id), source);
  }
  const data = new Map<string, Json>();
  for (const set of sets) {
    if (!isRecord(set)) continue;
    const id = String(set.id);
    if (data.has(id)) {
      problems.push(`duplicate data set id ${id}`);
      continue;
    }
    data.set(id, set);
    const anchor = isRecord(set.anchor) ? set.anchor : {};
    if (anchor.type === "source") {
      const source = sources.get(String(anchor.source_id));
      if (source === undefined) {
        problems.push(
          `data set ${id} is anchored to unknown source ${String(anchor.source_id)}`,
        );
        continue;
      }
      if (!["video", "audio", "image"].includes(String(source.kind))) {
        problems.push(
          `data set ${id} is anchored to source ${String(source.id)}, which has no media`,
        );
        continue;
      }
    }
    if (passedSets.has(set)) continue;
    const problem = setProblem(set, validFingerprint);
    if (problem) problems.push(`data set ${id} ${problem}`);
    else if (sealed(set)) passedSets.add(set);
  }

  const timeline = isRecord(project.timeline) ? project.timeline : {};
  const tracks = (Array.isArray(timeline.tracks) ? timeline.tracks : []).filter(
    isRecord,
  );
  const clips = new Map<string, { clip: Json; trackKind: unknown }>();
  for (const track of tracks) {
    for (const clip of Array.isArray(track.clips) ? track.clips : []) {
      if (isRecord(clip))
        clips.set(String(clip.id), { clip, trackKind: track.kind });
    }
  }
  const follows: Follow[] = [];
  let shownByCache: Map<string, Json[]> | undefined;
  /** Mirrors `Places::shown_by`. */
  const shownBy = (): Map<string, Json[]> => {
    if (shownByCache !== undefined) return shownByCache;
    const ordered = [...clips.values()].map((entry) => entry.clip);
    const shown = new Map<string, Set<number>>();
    ordered.forEach((clip, index) => {
      if (!isRecord(clip.composition)) return;
      const id = String(clip.composition.id);
      shown.set(id, (shown.get(id) ?? new Set<number>()).add(index));
    });
    const compositions = (
      Array.isArray(project.compositions) ? project.compositions : []
    ).filter(isRecord);
    for (let grown = true; grown;) {
      grown = false;
      for (const composition of compositions) {
        const outer = shown.get(String(composition.id));
        if (outer === undefined) continue;
        const nodes = Array.isArray(composition.nodes) ? composition.nodes : [];
        for (const node of nodes) {
          if (!isRecord(node) || !isRecord(node.op)) continue;
          if (node.op.type !== "group") continue;
          const id = String(node.op.composition);
          const inner = shown.get(id) ?? new Set<number>();
          const before = inner.size;
          for (const index of outer) inner.add(index);
          shown.set(id, inner);
          grown ||= inner.size > before;
        }
      }
    }
    shownByCache = new Map(
      [...shown].map(([id, indices]) => [
        id,
        [...indices].sort((a, b) => a - b).map((index) => ordered[index]),
      ]),
    );
    return shownByCache;
  };

  /** Mirrors `Places::check`; `undefined` when the binding is usable. */
  const check = (
    binding: Json,
    clock: Clock,
    slot: Slot,
    follower: string | undefined,
    at: string,
  ): string | undefined => {
    const set = data.get(String(binding.data));
    if (set === undefined) return "names an unknown data set";
    const kind = set.kind;
    const vec2Slot =
      slot.kind === "point" ||
      slot.kind === "vec2" ||
      slot.kind === "vertex" ||
      (slot.kind === "param" &&
        (slot.type === "vec2" || slot.type === undefined));
    const scalarSlot =
      slot.kind === "scalar" ||
      (slot.kind === "param" && slot.type === "float");
    if (!vec2Slot && !scalarSlot) return "is a value whose type takes no data";
    const accepted =
      slot.kind === "vertex"
        ? ["points"]
        : vec2Slot
          ? ["points", "scalars"]
          : ["scalars"];
    if (!accepted.includes(String(kind)))
      return `cannot follow ${String(kind)} data`;
    const channels = Array.isArray(set.channels) ? set.channels : [];
    if (!channels.includes(binding.channel)) return "names an unknown channel";
    const offset = binding.offset;
    const remap = binding.remap;
    const offsetOk =
      offset == null || (Array.isArray(offset) && offset.every(finite));
    const remapOk =
      remap == null ||
      (isRecord(remap) &&
        Array.isArray(remap.input) &&
        Array.isArray(remap.output) &&
        [...(remap.input as unknown[]), ...(remap.output as unknown[])].every(
          finite,
        ) &&
        Math.fround(remap.input[0] as number) !==
          Math.fround(remap.input[1] as number));
    if (!offsetOk || !remapOk)
      return "has a non-finite offset or remap, or a remap with equal inputs";
    const points = kind === "points";
    if (points && remap != null) return "has `remap` where it does not apply";
    if (!points && offset != null)
      return "has `offset` where it does not apply";
    if (!points && binding.space != null)
      return "has `space` where it does not apply";
    if (binding.measure === "extent") {
      if (!points) return "has `measure` where it does not apply";
      if (offset != null) return "has `offset` where it does not apply";
    }
    const anchor = isRecord(set.anchor) ? set.anchor : {};
    if (
      clock.kind === "picture" ||
      (anchor.type === "timeline" && clock.kind === "composition")
    )
      return "is keyed on a clock that refuses this anchor";
    if (anchor.type === "timeline") {
      if (binding.via != null)
        return "takes no `via` for a timeline-anchored data set";
      if (binding.space != null) return "has `space` where it does not apply";
      return undefined;
    }
    const via = binding.via;
    if (!isRecord(via)) return "needs `via` for a source-anchored data set";
    if (points && binding.space == null)
      return "needs `space` for a point read through `via`";
    const source = String(anchor.source_id);
    if (typeof via.clip === "string" && clock.kind === "timeline") {
      const entry = clips.get(via.clip);
      if (entry === undefined) return "reads through an unknown clip";
      if (String(entry.clip.source_id) !== source)
        return "reads through a reader of another source";
      if (binding.space === "canvas") {
        if (entry.trackKind !== "video")
          return "names a reader of the wrong kind for its clock";
        if (follower === via.clip)
          return "follows clips in canvas space in a cycle";
        if (follower !== undefined)
          follows.push({ follower, via: via.clip, at });
      }
      return undefined;
    }
    if (typeof via.node === "string" && clock.kind === "composition") {
      const nodes: unknown[] = Array.isArray(clock.composition.nodes)
        ? (clock.composition.nodes as unknown[])
        : [];
      const node = nodes.find(
        (candidate: unknown) =>
          isRecord(candidate) && candidate.id === via.node,
      );
      const op = isRecord(node) && isRecord(node.op) ? node.op : undefined;
      if (op?.type === "clip") {
        const other = (shownBy().get(String(clock.composition.id)) ?? []).find(
          (clip) => String(clip.source_id) !== source,
        );
        if (other !== undefined)
          return `reads through the clip node, and clip ${String(other.id)} shows the composition from another source`;
      } else if (op?.type !== "media")
        return "reads through a node that is not a media or clip node of its composition";
      else if (String(op.source_id) !== source)
        return "reads through a reader of another source";
      if (binding.space === "canvas")
        return "has `space` where it does not apply";
      return undefined;
    }
    return "names a reader of the wrong kind for its clock";
  };
  const report = (owner: string, at: string, problem: string | undefined) => {
    const text = `${owner} ${at} ${problem}`;
    if (problem && problems.at(-1) !== text) problems.push(text);
  };
  const usable = (id: unknown, at: string, owner: string): Json | undefined => {
    const set = data.get(String(id));
    if (set === undefined) report(owner, at, "names an unknown data set");
    return set;
  };

  walkPlaces(project, paramType, (place) => {
    const owner = ownerText(place.owner);
    if (place.use === "refused") {
      report(owner, place.at, place.problem);
      return;
    }
    if (place.use === "binding") {
      report(
        owner,
        place.at,
        check(place.binding, place.clock, place.slot, place.follower, place.at),
      );
      return;
    }
    const set = usable(place.reference.data, place.at, owner);
    if (set === undefined) return;
    const anchor = isRecord(set.anchor) ? set.anchor : {};
    if (place.use === "correction") {
      const clip = clips.get((place.owner as { clip: string }).clip)?.clip;
      if (set.kind !== "similarity")
        report(owner, place.at, `cannot follow ${String(set.kind)} data`);
      else if (anchor.type !== "source" || anchor.source_id !== clip?.source_id)
        report(
          owner,
          place.at,
          "corrects with data anchored to another source",
        );
      return;
    }
    const words = place.reference;
    const trackOk =
      anchor.type === "source"
        ? typeof words.track === "string" &&
          tracks.some(
            (other) => other.id === words.track && other.kind !== "caption",
          )
        : words.track == null;
    if (set.kind !== "words")
      report(owner, place.at, `cannot follow ${String(set.kind)} data`);
    else if (!trackOk || words.max_chars === 0)
      report(owner, place.at, "has an invalid words track or max_chars");
  });
  const graph = followProblem(follows);
  if (graph)
    problems.push(
      `clip ${graph.follow.follower} ${graph.follow.at} ${graph.problem}`,
    );
  return problems;
}

/**
 * The first canvas follow, in document order, that lies on a cycle; else the first whose
 * follower follows more than `MAX_FOLLOW_DEPTH` links deep. Mirrors `check_follow_graph`.
 */
function followProblem(
  follows: readonly Follow[],
): { follow: Follow; problem: string } | undefined {
  const index = new Map<string, number>();
  const node = (clip: string): number => {
    let found = index.get(clip);
    if (found === undefined) {
      found = index.size;
      index.set(clip, found);
    }
    return found;
  };
  const edges = follows.map((follow) => [
    node(follow.follower),
    node(follow.via),
  ]);
  const next: number[][] = Array.from({ length: index.size }, () => []);
  for (const [from, to] of edges) next[from].push(to);
  const unseen = -1;
  const order = new Array<number>(index.size).fill(unseen);
  const low = new Array<number>(index.size).fill(0);
  const component = new Array<number>(index.size).fill(unseen);
  const depth = new Array<number>(index.size).fill(0);
  const open: number[] = [];
  let visited = 0;
  let components = 0;
  for (let root = 0; root < index.size; root++) {
    if (order[root] !== unseen) continue;
    order[root] = low[root] = visited++;
    open.push(root);
    const calls: [number, number][] = [[root, 0]];
    while (calls.length > 0) {
      const call = calls[calls.length - 1];
      const at = call[0];
      if (call[1] < next[at].length) {
        const target = next[at][call[1]++];
        if (order[target] === unseen) {
          order[target] = low[target] = visited++;
          open.push(target);
          calls.push([target, 0]);
        } else if (component[target] === unseen) {
          low[at] = Math.min(low[at], order[target]);
        }
        continue;
      }
      calls.pop();
      if (calls.length > 0) {
        const parent = calls[calls.length - 1][0];
        low[parent] = Math.min(low[parent], low[at]);
      }
      depth[at] = next[at].reduce(
        (most, target) => Math.max(most, depth[target] + 1),
        0,
      );
      if (low[at] === order[at]) {
        for (;;) {
          const member = open.pop() as number;
          component[member] = components;
          if (member === at) break;
        }
        components++;
      }
    }
  }
  const cycle = edges.findIndex(
    ([from, to]) => component[from] === component[to],
  );
  if (cycle >= 0)
    return {
      follow: follows[cycle],
      problem: "follows clips in canvas space in a cycle",
    };
  const deep = edges.findIndex(([from]) => depth[from] > MAX_FOLLOW_DEPTH);
  if (deep >= 0)
    return {
      follow: follows[deep],
      problem: `follows clips in canvas space more than ${MAX_FOLLOW_DEPTH} deep`,
    };
  return undefined;
}

/** A property a data set can be bound to, by {@link bindableProperties}. */
export interface BindableProperty {
  /** The property path in the syntax of {@link DataReference.property}. */
  readonly property: string;
  /**
   * The data kinds it reads: `points` and `scalars` for a binding (`{ mode: "data" }`, a point
   * or two-component value following `points`, or one channel per component of `scalars`),
   * `points` alone for a mask's `shape.path` (one channel per vertex), `similarity` for
   * `visual.correction`, `words` for a caption track's `captions`.
   */
  readonly accepts: readonly ("points" | "scalars" | "similarity" | "words")[];
}

const TWO: BindableProperty["accepts"] = ["points", "scalars"];
const ONE: BindableProperty["accepts"] = ["scalars"];
const POINTS: BindableProperty["accepts"] = ["points"];

/** What a binding on a value of `slot` reads, as `Places::check` decides it; none for others. */
function acceptsSlot(slot: Slot): BindableProperty["accepts"] | undefined {
  if (slot.kind === "vertex") return POINTS;
  if (
    slot.kind === "point" ||
    slot.kind === "vec2" ||
    (slot.kind === "param" && (slot.type === "vec2" || slot.type === undefined))
  )
    return TWO;
  if (
    slot.kind === "scalar" ||
    (slot.kind === "param" && slot.type === "float")
  )
    return ONE;
  return undefined;
}

const SHAPE_DEFS = (PROJECT_SHAPE as { $defs: Record<string, Json> }).$defs;

function maskShapeFields(type: unknown): [string, Slot][] {
  const variants = (SHAPE_DEFS.ShapeGeometry?.oneOf ?? []) as Json[];
  const variant = variants.find(
    (candidate) =>
      ((candidate.properties as Json | undefined)?.type as Json | undefined)
        ?.const === type,
  );
  return Object.entries((variant?.properties ?? {}) as Record<string, Json>)
    .filter(
      ([, field]) =>
        typeof field.$ref === "string" &&
        field.$ref.startsWith("#/$defs/Animated"),
    )
    .map(([field]) => [
      field,
      field === "path"
        ? { kind: "vertex" }
        : slotOf(
            field === "center" ? "point" : field === "size" ? "vec2" : "scalar",
          ),
    ]);
}

function partsOf(property: string, value: unknown): BindableProperty[] {
  if (!isRecord(value)) return [];
  if (value.mode === "split" && Array.isArray(value.channels))
    return value.channels.map((_: unknown, index) => ({
      property: `${property}.channels[${index}]`,
      accepts: ONE,
    }));
  return value.mode === "path"
    ? [{ property: `${property}.distance`, accepts: ONE }]
    : [];
}

function effectParams(effect: unknown, prefix: string): BindableProperty[] {
  if (!isRecord(effect)) return [];
  const rules = BUILTIN_EFFECT_RULES[String(effect.id)];
  const params = isRecord(effect.params) ? effect.params : {};
  const names =
    rules === undefined ? Object.keys(params) : Object.keys(rules.params);
  return names.flatMap((name) => {
    const accepts = acceptsSlot({
      kind: "param",
      type: rules?.params[name]?.type,
    });
    const property = `${prefix}${name}`;
    return [
      ...(accepts === undefined ? [] : [{ property, accepts }]),
      ...partsOf(property, params[name]),
    ];
  });
}

function maskProperties(masks: unknown): BindableProperty[] {
  return (Array.isArray(masks) ? masks : []).flatMap((mask: unknown, index) => {
    if (!isRecord(mask) || !isRecord(mask.shape)) return [];
    const at = `masks[${index}]`;
    return [
      ...maskShapeFields(mask.shape.type).flatMap(([field, slot]) => {
        const accepts = acceptsSlot(slot);
        const property = `${at}.shape.${field}`;
        return accepts === undefined
          ? []
          : [
              { property, accepts },
              ...partsOf(property, (mask.shape as Json)[field]),
            ];
      }),
      { property: `${at}.feather`, accepts: ONE },
    ];
  });
}

const visualProperties = (
  prefix: string,
  visual: unknown,
): BindableProperty[] => {
  const held = isRecord(visual) ? visual : {};
  return [
    { property: `${prefix}.position`, accepts: TWO },
    ...partsOf(`${prefix}.position`, held.position),
    { property: `${prefix}.scale`, accepts: TWO },
    ...partsOf(`${prefix}.scale`, held.scale),
    { property: `${prefix}.rotation_degrees`, accepts: ONE },
    { property: `${prefix}.opacity`, accepts: ONE },
  ];
};

const audioProperties: BindableProperty[] = [
  { property: "audio.gain", accepts: ONE },
  { property: "audio.pan", accepts: ONE },
];

const ANIMATING_EFFECT_PARAMS: Readonly<Record<string, readonly string[]>> = {
  compressor: ["threshold_db", "ratio", "knee_db", "makeup_db"],
  expander: ["threshold_db", "ratio", "range_db"],
  ducker: ["threshold", "depth_db"],
  delay: ["feedback", "mix"],
  reverb: ["mix"],
};

// Mirrors `AudioEffect::for_each_param` over a chain.
function audioEffectParams(
  effects: unknown,
  prefix: string,
): [string, unknown][] {
  const params: [string, unknown][] = [];
  (Array.isArray(effects) ? effects : []).forEach((effect: unknown, index) => {
    if (!isRecord(effect)) return;
    const at = `${prefix}[${index}]`;
    if (effect.type === "eq")
      (Array.isArray(effect.bands) ? effect.bands : []).forEach(
        (band: unknown, position: number) => {
          if (!isRecord(band)) return;
          for (const name of ["frequency_hz", "q", "gain_db"])
            params.push([`${at}.bands[${position}].${name}`, band[name]]);
        },
      );
    for (const name of ANIMATING_EFFECT_PARAMS[String(effect.type)] ?? [])
      params.push([`${at}.${name}`, effect[name]]);
    if (effect.type === "matrix")
      for (const row of ["left", "right"])
        (Array.isArray(effect[row]) ? effect[row] : []).forEach(
          (gain: unknown, from: number) => {
            params.push([`${at}.${row}[${from}]`, gain]);
          },
        );
  });
  return params;
}

const effectProperties = (effects: unknown, prefix: string) =>
  audioEffectParams(effects, prefix).map(([property]): BindableProperty => ({
    property,
    accepts: ONE,
  }));

const busProperties = (bus: Json | undefined, prefix: string) => [
  { property: `${prefix}gain`, accepts: ONE },
  { property: `${prefix}pan`, accepts: ONE },
  ...(Array.isArray(bus?.sends) ? bus.sends : []).map(
    (_: unknown, index: number): BindableProperty => ({
      property: `${prefix}sends[${index}].gain`,
      accepts: ONE,
    }),
  ),
  ...effectProperties(bus?.effects, `${prefix}effects`),
];

/**
 * The properties of `owner` in `project` a data set can be bound to, in the order
 * {@link dataReferences} lists references: each with the kinds it reads, by the rules project
 * validation applies to a binding there. Masks, merge layers and the parameters of a host effect
 * are those `project` has; a built-in effect lists every parameter that reads data. A value
 * `project` holds as `split` also lists its channels (`visual.scale.channels[1]`), and a position
 * on a path its `distance`, each reading `scalars`. Values drawn
 * on a picture clock (generators, caption styles) and an owner `project` lacks give none.
 */
export function bindableProperties(
  project: object,
  owner: DataOwner,
): BindableProperty[] {
  const root = project as Json;
  const timeline = isRecord(root.timeline) ? root.timeline : {};
  const tracks = (Array.isArray(timeline.tracks) ? timeline.tracks : []).filter(
    isRecord,
  );
  const sources = (Array.isArray(root.sources) ? root.sources : []).filter(
    isRecord,
  );
  switch (owner.kind) {
    case "clip": {
      for (const track of tracks)
        for (const clip of Array.isArray(track.clips) ? track.clips : []) {
          if (!isRecord(clip) || clip.id !== owner.clip) continue;
          const audio = [
            ...audioProperties,
            ...effectProperties(
              isRecord(clip.audio) ? clip.audio.effects : undefined,
              "audio.effects",
            ),
          ];
          if (track.kind !== "video") return audio;
          const source = sources.find((entry) => entry.id === clip.source_id);
          const pictured = source?.kind === "video" || source?.kind === "image";
          return [
            ...visualProperties("visual", clip.visual),
            ...maskProperties(clip.masks),
            ...audio,
            ...(pictured
              ? [
                  {
                    property: "visual.correction",
                    accepts: ["similarity"],
                  } as const,
                ]
              : []),
          ];
        }
      return [];
    }
    case "transition": {
      const track = tracks.find((entry) => entry.id === owner.track);
      const transition = (
        Array.isArray(track?.transitions) ? track.transitions : []
      ).find(
        (entry: unknown) =>
          isRecord(entry) &&
          entry.from_clip === owner.from &&
          entry.to_clip === owner.to,
      ) as Json | undefined;
      return effectParams(transition?.effect, "effect.params.");
    }
    case "track": {
      const track = tracks.find((entry) => entry.id === owner.track);
      if (track === undefined) return [];
      return track.kind === "caption"
        ? [{ property: "captions", accepts: ["words"] }]
        : busProperties(
            isRecord(track.audio) ? track.audio : undefined,
            "audio.",
          );
    }
    case "master":
      return [
        { property: "audio.gain", accepts: ONE },
        ...effectProperties(
          isRecord(root.audio) ? root.audio.effects : undefined,
          "audio.effects",
        ),
      ];
    case "bus": {
      const audio = isRecord(root.audio) ? root.audio : {};
      const bus = (Array.isArray(audio.buses) ? audio.buses : []).find(
        (entry: unknown) => isRecord(entry) && entry.id === owner.bus,
      ) as Json | undefined;
      return bus === undefined ? [] : busProperties(bus, "");
    }
    case "source":
      return [];
    case "node": {
      const compositions = (
        Array.isArray(root.compositions) ? root.compositions : []
      ).filter(isRecord);
      const composition = compositions.find(
        (entry) => entry.id === owner.composition,
      );
      const node = (
        Array.isArray(composition?.nodes) ? composition.nodes : []
      ).find((entry: unknown) => isRecord(entry) && entry.id === owner.node) as
        Json | undefined;
      const op = isRecord(node?.op) ? node.op : {};
      switch (op.type) {
        case "effect":
          return effectParams(op.effect, "effect.params.");
        case "transition":
          return [
            ...effectParams(op.effect, "effect.params."),
            { property: "progress", accepts: ONE },
          ];
        case "transform":
          return visualProperties("transform", op.transform);
        case "merge":
          return (Array.isArray(op.layers) ? op.layers : []).map(
            (_: unknown, index) => ({
              property: `layers[${index}].opacity`,
              accepts: ONE,
            }),
          );
        case "key_mix":
          return [{ property: "opacity", accepts: ONE }];
        case "shape_mask":
          return maskProperties(op.masks);
        case "group": {
          const group = compositions.find(
            (entry) => entry.id === op.composition,
          );
          return (Array.isArray(group?.controls) ? group.controls : []).flatMap(
            (control: unknown) => {
              if (!isRecord(control)) return [];
              const target = (
                Array.isArray(group?.nodes) ? group.nodes : []
              ).find(
                (entry: unknown) =>
                  isRecord(entry) && entry.id === control.node,
              ) as Json | undefined;
              const targetOp = isRecord(target?.op) ? target.op : undefined;
              const type =
                (targetOp?.type === "effect" ||
                  targetOp?.type === "transition") &&
                isRecord(targetOp.effect)
                  ? BUILTIN_EFFECT_RULES[String(targetOp.effect.id)]?.params[
                      String(control.param)
                    ]?.type
                  : undefined;
              const accepts = acceptsSlot({ kind: "param", type });
              return accepts === undefined
                ? []
                : [{ property: `controls.${String(control.name)}`, accepts }];
            },
          );
        }
        default:
          return [];
      }
    }
  }
}
