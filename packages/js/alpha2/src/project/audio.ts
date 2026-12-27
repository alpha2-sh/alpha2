import {
  AUDIO_EFFECT_STATE_MARGIN_MS,
  MAX_AUDIO_BUSES,
  MAX_AUDIO_CHANNELS,
  MAX_AUDIO_DELAY_MS,
  MAX_AUDIO_EFFECTS,
  MAX_AUDIO_SENDS,
  MAX_CHAIN_EFFECTS,
  MAX_CHANNEL_GAIN,
  MAX_COMPRESSOR_RATIO,
  MAX_DELAY_FEEDBACK,
  MAX_DELAY_MS,
  MAX_ENVELOPE_MS,
  MAX_EQ_BANDS,
  MAX_EQ_FREQUENCY_HZ,
  MAX_EQ_GAIN_DB,
  MAX_EQ_Q,
  MAX_EXPANDER_RANGE_DB,
  MAX_GAIN,
  MAX_HOLD_MS,
  MAX_KNEE_DB,
  MAX_LOOKAHEAD_MS,
  MAX_MAKEUP_DB,
  MAX_MATRIX_GAIN,
  MAX_PITCH_CENTS,
  MIN_EQ_FREQUENCY_HZ,
  MIN_EQ_Q,
  MIN_LEVEL_DB,
  REVERB_DELAY_MS,
  TICKS_PER_SECOND,
  type Project,
} from "../generated/project-schema.js";
import {
  resolveAudioRouting,
  routeAudio,
  type ResolvedAudioRouting,
  type RoutedAudio,
  type RoutedKey,
  type RoutedNode,
  type RoutingInput,
} from "../audio-routing.js";
import {
  animationValues,
  finiteNumber,
  isRecord,
  optionalFinite,
  text,
  validRange,
  validScalarAnimation,
} from "./primitives.js";

export function audioProblems(clipId: string, audio: unknown): string[] {
  if (audio === undefined) return [];
  if (!isRecord(audio)) return [`clip ${clipId} has invalid audio properties`];
  const problems: string[] = [];
  const range = (
    animated: unknown,
    low: number,
    high: number,
    name: string,
  ): void => {
    if (animated === undefined) return;
    const values = animationValues<unknown>(animated);
    if (values === undefined) {
      problems.push(`clip ${clipId} has invalid ${name} keyframes`);
      return;
    }
    if (
      values.some(
        (value) => !finiteNumber(value) || value < low || value > high,
      )
    ) {
      problems.push(`clip ${clipId} has ${name} outside ${low}..${high}`);
    }
  };
  range(audio.gain, 0, MAX_GAIN, "gain");
  range(audio.pan, -1, 1, "pan");
  const fadeIn = optionalFinite(audio.fade_in, 0);
  const fadeOut = optionalFinite(audio.fade_out, 0);
  if (
    fadeIn === undefined ||
    fadeIn < 0 ||
    fadeOut === undefined ||
    fadeOut < 0
  ) {
    problems.push(`clip ${clipId} has a negative fade`);
  }
  if (!validEffects(audio.effects) || effectKeys(audio.effects).length > 0) {
    problems.push(`clip ${clipId} has invalid audio effects`);
  }
  const pitch = optionalFinite(audio.pitch_cents, 0);
  if (
    (audio.channel_map != null && !validChannelMap(audio.channel_map)) ||
    pitch === undefined ||
    Math.abs(Math.fround(pitch)) > MAX_PITCH_CENTS
  ) {
    problems.push(`clip ${clipId} has invalid audio properties`);
  }
  return problems;
}

/** Mirrors `ChannelMap::is_valid`. */
function validChannelMap(map: unknown): boolean {
  if (!isRecord(map)) return false;
  const rows = [map.left, map.right];
  const validRow = (row: unknown): row is readonly unknown[] =>
    Array.isArray(row) &&
    row.length <= MAX_AUDIO_CHANNELS &&
    row.every((term) => {
      if (!isRecord(term)) return false;
      const gain = term.gain ?? 1;
      return (
        Number.isInteger(term.channel) &&
        (term.channel as number) >= 0 &&
        (term.channel as number) < MAX_AUDIO_CHANNELS &&
        finiteNumber(gain) &&
        Math.abs(gain) <= MAX_CHANNEL_GAIN
      );
    });
  return rows.every(validRow) && rows.some((row) => row.length > 0);
}

function positiveMs(value: unknown): boolean {
  return finiteNumber(value) && value > 0 && value <= MAX_ENVELOPE_MS;
}

// The model stores these as 32-bit floats; its limits are already 32-bit.
function f32Within(value: unknown, min: number, max: number): boolean {
  if (!finiteNumber(value)) return false;
  const single = Math.fround(value);
  return single >= min && single <= max;
}

// Mirrors the model's `valid_range` over an animating effect parameter.
function paramWithin(animation: unknown, min: number, max: number): boolean {
  const values = animationValues<unknown>(animation);
  return (
    values !== undefined && values.every((value) => f32Within(value, min, max))
  );
}

const SMALLEST_POSITIVE_F32 = 2 ** -149;

export type ParamRange = readonly [min: number, max: number];

export const EFFECT_PARAMS: Readonly<
  Record<string, readonly (readonly [name: string, range: ParamRange])[]>
> = {
  compressor: [
    ["threshold_db", [MIN_LEVEL_DB, 0]],
    ["ratio", [1, MAX_COMPRESSOR_RATIO]],
    ["knee_db", [0, MAX_KNEE_DB]],
    ["makeup_db", [-MAX_MAKEUP_DB, MAX_MAKEUP_DB]],
  ],
  expander: [
    ["threshold_db", [MIN_LEVEL_DB, 0]],
    ["ratio", [1, MAX_COMPRESSOR_RATIO]],
    ["range_db", [0, MAX_EXPANDER_RANGE_DB]],
  ],
  delay: [
    ["feedback", [0, MAX_DELAY_FEEDBACK]],
    ["mix", [0, 1]],
  ],
  ducker: [
    ["threshold", [SMALLEST_POSITIVE_F32, Infinity]],
    ["depth_db", [MIN_LEVEL_DB, 0]],
  ],
  reverb: [["mix", [0, 1]]],
};

export const EQ_BAND_PARAMS: readonly (readonly [
  name: string,
  range: ParamRange,
])[] = [
  ["frequency_hz", [MIN_EQ_FREQUENCY_HZ, MAX_EQ_FREQUENCY_HZ]],
  ["q", [MIN_EQ_Q, MAX_EQ_Q]],
  ["gain_db", [-MAX_EQ_GAIN_DB, MAX_EQ_GAIN_DB]],
];

export const MATRIX_GAIN_RANGE: ParamRange = [
  -MAX_MATRIX_GAIN,
  MAX_MATRIX_GAIN,
];

export function effectParams(
  effect: Record<string, unknown>,
): [path: string, value: unknown][] {
  const params: [string, unknown][] = [];
  if (effect.type === "eq")
    (Array.isArray(effect.bands) ? effect.bands : []).forEach(
      (band: unknown, index: number) => {
        if (!isRecord(band)) return;
        for (const [name] of EQ_BAND_PARAMS)
          params.push([`bands[${index}].${name}`, band[name]]);
      },
    );
  for (const [name] of EFFECT_PARAMS[String(effect.type)] ?? [])
    params.push([name, effect[name]]);
  if (effect.type === "matrix")
    for (const row of ["left", "right"])
      (Array.isArray(effect[row]) ? effect[row] : []).forEach(
        (value: unknown, from: number) => {
          params.push([`${row}[${from}]`, value]);
        },
      );
  return params;
}

export function withEffectParams(
  effect: Record<string, unknown>,
  map: (value: unknown, range: ParamRange, place: string) => unknown,
): Record<string, unknown> {
  const type = String(effect.type);
  const next: Record<string, unknown> = { ...effect };
  if (type === "eq" && Array.isArray(effect.bands))
    next.bands = effect.bands.map((band: unknown) => {
      if (!isRecord(band)) return band;
      const mapped: Record<string, unknown> = { ...band };
      for (const [name, range] of EQ_BAND_PARAMS)
        if (band[name] !== undefined)
          mapped[name] = map(band[name], range, `EqBand.${name}`);
      return mapped;
    });
  for (const [name, range] of EFFECT_PARAMS[type] ?? [])
    if (effect[name] !== undefined)
      next[name] = map(effect[name], range, `AudioEffect[${type}].${name}`);
  if (type === "matrix")
    for (const row of ["left", "right"]) {
      const gains = effect[row];
      if (Array.isArray(gains))
        next[row] = gains.map((value: unknown) =>
          value === undefined
            ? value
            : map(value, MATRIX_GAIN_RANGE, `AudioEffect[matrix].${row}`),
        );
    }
  return next;
}

function rangeOf(type: string, name: string): ParamRange {
  const found = (
    type === "eq" ? EQ_BAND_PARAMS : (EFFECT_PARAMS[type] ?? [])
  ).find(([param]) => param === name);
  if (!found) throw new Error(`no ${type} parameter ${name}`);
  return found[1];
}

function paramIn(
  record: Record<string, unknown>,
  type: string,
  name: string,
  optional = false,
): boolean {
  const value = record[name];
  return (
    (optional && value === undefined) ||
    paramWithin(value, ...rangeOf(type, name))
  );
}

// Mirrors `DetectorFilter::is_valid`.
function validDetectorFilter(filter: unknown): boolean {
  return (
    filter == null ||
    (isRecord(filter) &&
      f32Within(
        filter.frequency_hz,
        MIN_EQ_FREQUENCY_HZ,
        MAX_EQ_FREQUENCY_HZ,
      ) &&
      f32Within(filter.q, MIN_EQ_Q, MAX_EQ_Q))
  );
}

function validAudioEffect(effect: unknown): boolean {
  if (!isRecord(effect)) return false;
  const param = (name: string, optional = false) =>
    paramIn(effect, String(effect.type), name, optional);
  switch (effect.type) {
    case "eq": {
      const bands = effect.bands;
      return (
        Array.isArray(bands) &&
        bands.length > 0 &&
        bands.length <= MAX_EQ_BANDS &&
        bands.every(
          (band: unknown) =>
            isRecord(band) &&
            paramIn(band, "eq", "frequency_hz") &&
            paramIn(band, "eq", "q") &&
            paramIn(band, "eq", "gain_db", true),
        )
      );
    }
    case "compressor":
      return (
        (effect.sidechain == null || isRecord(effect.sidechain)) &&
        param("threshold_db") &&
        param("ratio") &&
        param("knee_db", true) &&
        param("makeup_db", true) &&
        positiveMs(effect.attack_ms) &&
        positiveMs(effect.release_ms) &&
        f32Within(effect.lookahead_ms ?? 0, 0, MAX_LOOKAHEAD_MS) &&
        validDetectorFilter(effect.detector_filter)
      );
    case "expander":
      return (
        (effect.sidechain == null || isRecord(effect.sidechain)) &&
        param("threshold_db") &&
        param("ratio") &&
        param("range_db", true) &&
        positiveMs(effect.attack_ms) &&
        f32Within(effect.hold_ms ?? 0, 0, MAX_HOLD_MS) &&
        positiveMs(effect.release_ms) &&
        f32Within(effect.lookahead_ms ?? 0, 0, MAX_LOOKAHEAD_MS) &&
        validDetectorFilter(effect.detector_filter)
      );
    case "delay":
      return (
        f32Within(effect.time_ms, 1, MAX_DELAY_MS) &&
        param("feedback") &&
        param("mix")
      );
    case "matrix":
      return [effect.left, effect.right].every(
        (row) =>
          Array.isArray(row) &&
          row.length === 2 &&
          row.every((gain: unknown) => paramWithin(gain, ...MATRIX_GAIN_RANGE)),
      );
    case "reverb":
      return (
        [effect.room_size, effect.damping].every(
          (value) => finiteNumber(value) && value >= 0 && value <= 1,
        ) && param("mix")
      );
    case "ducker":
      return (
        isRecord(effect.sidechain) &&
        param("threshold") &&
        param("depth_db") &&
        positiveMs(effect.attack_ms) &&
        positiveMs(effect.release_ms)
      );
    default:
      return false;
  }
}

// Mirrors `AudioEffect::sidechain` over a chain.
function effectKeys(effects: unknown): RoutedKey[] {
  if (!Array.isArray(effects)) return [];
  const keys: RoutedKey[] = [];
  let lookaheadFromEffect = 0;
  for (const effect of [...(effects as unknown[])].reverse()) {
    if (!isRecord(effect)) continue;
    lookaheadFromEffect += effectLookaheadTicks(effect);
    const sidechain = sideChainOf(effect);
    if (sidechain !== undefined)
      keys.unshift({ ...sidechain, lookaheadFromEffect });
  }
  return keys;
}

function validEffects(effects: unknown): boolean {
  if (effects === undefined) return true;
  return (
    Array.isArray(effects) &&
    effects.length <= MAX_CHAIN_EFFECTS &&
    effects.every(validAudioEffect)
  );
}

const TICKS_PER_MS = TICKS_PER_SECOND / 1000;
const OVER_THE_DELAY_LIMIT_TICKS = (MAX_AUDIO_DELAY_MS + 1) * TICKS_PER_MS;

// Mirrors the model's `ms_ticks`.
function msTicks(milliseconds: unknown): number {
  if (!finiteNumber(milliseconds)) return 0;
  const single = Math.fround(milliseconds);
  if (!(single > 0)) return 0;
  return Math.min(Math.ceil(single * TICKS_PER_MS), OVER_THE_DELAY_LIMIT_TICKS);
}

function effectDelayTicks(effect: Record<string, unknown>): number {
  if (effect.type === "reverb") return REVERB_DELAY_MS * TICKS_PER_MS;
  if (effect.type === "delay") return msTicks(effect.time_ms);
  return effectLookaheadTicks(effect);
}

function effectLookaheadTicks(effect: Record<string, unknown>): number {
  return effect.type === "compressor" || effect.type === "expander"
    ? msTicks(effect.lookahead_ms)
    : 0;
}

function chainLoad(effects: unknown): {
  count: number;
  delay: number;
  lookahead: number;
} {
  const load = { count: 0, delay: 0, lookahead: 0 };
  if (!Array.isArray(effects)) return load;
  for (const effect of effects) {
    load.count += 1;
    if (!isRecord(effect)) continue;
    load.delay += effectDelayTicks(effect);
    load.lookahead += effectLookaheadTicks(effect);
  }
  return load;
}

export interface TrackAudioLoad {
  readonly id: string;
  readonly count: number;
  readonly delay: number;
  readonly clips: readonly ClipEffectHold[];
  readonly route: RoutedNode;
}

interface ClipEffectHold {
  readonly startLessOwnAndTrackLead: number;
  readonly end: number;
  readonly count: number;
  readonly delay: number;
}

interface AudioLoadEdge {
  readonly at: number;
  readonly ends: boolean;
  readonly count: number;
  readonly delay: number;
}

function routedNode(label: string, audio: unknown): RoutedNode {
  const record = isRecord(audio) ? audio : {};
  const sends = Array.isArray(record.sends) ? record.sends : [];
  return {
    label,
    output: record.output == null ? undefined : text(record.output),
    sends: sends.map((send: unknown) => (isRecord(send) ? text(send.to) : "")),
    lookahead: chainLoad(record.effects).lookahead,
    keys: effectKeys(record.effects),
  };
}

function audioBuses(master: unknown): readonly unknown[] {
  return isRecord(master) && Array.isArray(master.buses) ? master.buses : [];
}

// Mirrors `Project::audio_routing` and the alignment `Project::audio_effect_load` counts.
export function routedAudio(
  master: unknown,
  tracks: readonly (TrackAudioLoad | undefined)[],
): RoutedAudio {
  const buses = audioBuses(master).filter(isRecord);
  const masterEffects = isRecord(master) ? master.effects : undefined;
  return routeAudio(
    tracks.map((track) => track?.route ?? routedNode("track ", undefined)),
    tracks.map((track) => track?.id ?? ""),
    buses.map((bus) => routedNode(`bus ${text(bus.id)}`, bus)),
    buses.map((bus) => text(bus.id)),
    {
      lookahead: chainLoad(masterEffects).lookahead,
      keys: effectKeys(masterEffects),
    },
  );
}

/**
 * The routing of a project's audio as the engine resolves it, or every problem that stops it from
 * resolving: a repeated bus id, an output, send or key naming no track or bus, or a cycle, in the
 * words of {@link validateProject}.
 */
export type AudioRouting =
  | ({ readonly ok: true } & ResolvedAudioRouting)
  | { readonly ok: false; readonly problems: readonly string[] };

/**
 * Resolves every output, send and effect key of `project` into the graph the engine mixes, and
 * says which edges carry signal and which tracks and buses are heard and mixed under mute and solo.
 *
 * - `order` lists every track and bus after the nodes that feed or key it.
 * - `edges` are grouped by what reads them: tracks, then buses, then the master. Within a group,
 *   the sums come first, by source, each source's output before its sends; keys follow by effect.
 * - `tracks` and `buses` are parallel to `timeline.tracks` and `audio.buses`.
 *
 * A muted track or bus feeds and keys nothing. With nothing soloed every other output and send is
 * live. Otherwise one is live when its source is soloed or fed by a soloed node, or its bus is
 * soloed or feeds one, and only while that bus is heard. Solo does not silence a key: a key is live
 * when its source is unmuted and the keyed effect runs, and a node mixed only to form a key takes
 * every unmuted input.
 */
export function audioRouting(project: Project): AudioRouting {
  const tracks: readonly unknown[] = Array.isArray(project.timeline?.tracks)
    ? project.timeline.tracks
    : [];
  const trackIds = tracks.map((track) =>
    isRecord(track) ? text(track.id) : "",
  );
  const trackAudio = tracks.map((track) =>
    isRecord(track) ? track.audio : undefined,
  );
  const buses = audioBuses(project.audio).map((bus) =>
    isRecord(bus) ? bus : {},
  );
  const busIds = buses.map((bus) => text(bus.id));
  const masterEffects = isRecord(project.audio)
    ? project.audio.effects
    : undefined;
  const { problems } = routeAudio(
    trackAudio.map((audio, index) =>
      routedNode(`track ${trackIds[index]}`, audio),
    ),
    trackIds,
    buses.map((bus, index) => routedNode(`bus ${busIds[index]}`, bus)),
    busIds,
    {
      lookahead: chainLoad(masterEffects).lookahead,
      keys: effectKeys(masterEffects),
    },
  );
  if (problems.length > 0) return { ok: false, problems };
  return {
    ok: true,
    ...resolveAudioRouting(
      trackAudio.map(routingInput),
      trackIds,
      buses.map(routingInput),
      busIds,
      keyedEffects(masterEffects),
    ),
  };
}

function routingInput(audio: unknown): RoutingInput {
  const record = isRecord(audio) ? audio : {};
  const sends = Array.isArray(record.sends) ? record.sends : [];
  return {
    output: record.output == null ? undefined : text(record.output),
    sends: sends.map((send: unknown) => (isRecord(send) ? text(send.to) : "")),
    keys: keyedEffects(record.effects),
    muted: record.muted === true,
    solo: record.solo === true,
  };
}

function keyedEffects(effects: unknown): RoutingInput["keys"] {
  if (!Array.isArray(effects)) return [];
  return effects.flatMap((effect: unknown, index) => {
    const sidechain = isRecord(effect) ? sideChainOf(effect) : undefined;
    return sidechain === undefined ? [] : [{ effect: index, ...sidechain }];
  });
}

function sideChainOf(
  effect: Record<string, unknown>,
): { kind: "track" | "bus"; id: string } | undefined {
  const sidechain = effect.sidechain;
  if (
    !isRecord(sidechain) ||
    !["compressor", "expander", "ducker"].includes(text(effect.type))
  )
    return undefined;
  const kind = "track" in sidechain ? "track" : "bus";
  return { kind, id: text(sidechain[kind]) };
}

function validSends(sends: unknown): boolean {
  return (
    sends === undefined ||
    (Array.isArray(sends) && sends.length <= MAX_AUDIO_SENDS)
  );
}

// Mirrors the bus and send checks of the model's `validate_audio_graph`.
export function busProblems(
  master: unknown,
  tracks: readonly unknown[],
): string[] {
  const problems: string[] = [];
  const buses = audioBuses(master);
  if (buses.length > MAX_AUDIO_BUSES)
    problems.push(
      `project has ${buses.length} audio buses; the maximum is ${MAX_AUDIO_BUSES}`,
    );
  for (const bus of buses)
    if (!(
      isRecord(bus) &&
      validScalarAnimation(bus.gain, 0, MAX_GAIN) &&
      validScalarAnimation(bus.pan, -1, 1) &&
      validEffects(bus.effects) &&
      validSends(bus.sends)
    ))
      problems.push(
        `bus ${isRecord(bus) ? text(bus.id) : ""} has invalid audio bus settings`,
      );
  const senders = [
    ...tracks.map((track): [string, unknown] =>
      isRecord(track) ? [`track ${text(track.id)}`, track.audio] : ["", {}],
    ),
    ...buses.map((bus): [string, unknown] =>
      isRecord(bus) ? [`bus ${text(bus.id)}`, bus] : ["", {}],
    ),
  ];
  for (const [label, audio] of senders) {
    const sends = isRecord(audio) ? audio.sends : undefined;
    if (!Array.isArray(sends)) continue;
    for (const send of sends)
      if (!(isRecord(send) && validScalarAnimation(send.gain, 0, MAX_GAIN)))
        problems.push(
          `${label} has an invalid send to bus ${isRecord(send) ? text(send.to) : ""}`,
        );
  }
  return problems;
}

const CENTS_PER_OCTAVE = 1200;

// Mirrors `Clip::stretches_audio`.
function stretchesAudio(clip: Record<string, unknown>): boolean {
  if (!isRecord(clip.audio)) return false;
  const preserved = clip.audio.preserve_pitch === true;
  const pitch = clip.audio.pitch_cents;
  const cents = finiteNumber(pitch) ? Math.fround(pitch) : 0;
  if (cents === 0 && !preserved) return false;
  const map = clip.time_map;
  if (isRecord(map) && map.type === "curve") return true;
  if (
    map !== undefined &&
    !(isRecord(map) && (map.type === "forward" || map.type === "reverse"))
  )
    return false;
  const timeline = clip.timeline_range;
  const source = clip.source_range;
  if (!validRange(timeline) || !validRange(source)) return false;
  const length = (range: unknown) => {
    const { start, end } = range as { start: number; end: number };
    return end - start;
  };
  if (cents === 0) return length(timeline) !== length(source);
  // A pitch ratio is rational, and so can equal a speed, only at whole octaves.
  const octaves = [-2, -1, 1, 2].find(
    (octaves) => cents === CENTS_PER_OCTAVE * octaves,
  );
  return !(
    preserved &&
    octaves !== undefined &&
    length(source) * 2 ** Math.max(0, -octaves) ===
      length(timeline) * 2 ** Math.max(0, octaves)
  );
}

export function trackAudioLoad(track: unknown): TrackAudioLoad | undefined {
  if (!isRecord(track)) return undefined;
  const margin = AUDIO_EFFECT_STATE_MARGIN_MS * TICKS_PER_MS;
  const bus = chainLoad(
    isRecord(track.audio) ? track.audio.effects : undefined,
  );
  const clips: ClipEffectHold[] = [];
  if (Array.isArray(track.clips))
    for (const clip of track.clips) {
      if (!isRecord(clip) || !isRecord(clip.audio)) continue;
      if (!validRange(clip.timeline_range)) continue;
      // A stretched read holds state like one effect, without delay.
      const chain = chainLoad(clip.audio.effects);
      const own = {
        ...chain,
        count: chain.count + Number(stretchesAudio(clip)),
      };
      if (own.count === 0) continue;
      const lead = bus.lookahead + own.lookahead + margin;
      const { start, end } = clip.timeline_range as {
        start: number;
        end: number;
      };
      clips.push({
        startLessOwnAndTrackLead: start - lead,
        end,
        count: own.count,
        delay: own.delay,
      });
    }
  return {
    id: text(track.id),
    count: bus.count,
    delay: bus.delay,
    clips,
    route: routedNode(`track ${text(track.id)}`, track.audio),
  };
}

/** Mirrors `Project::audio_effect_load`. */
export function audioEffectProblems(
  master: unknown,
  tracks: readonly (TrackAudioLoad | undefined)[],
  routed: RoutedAudio,
): string[] {
  const held = chainLoad(isRecord(master) ? master.effects : undefined);
  let effects = held.count;
  let delay = held.delay + routed.edgeDelay;
  for (const bus of audioBuses(master)) {
    const load = chainLoad(isRecord(bus) ? bus.effects : undefined);
    effects += load.count;
    delay += load.delay;
  }
  for (const track of tracks) {
    if (track === undefined) continue;
    effects += track.count;
    delay += track.delay;
  }
  const edges = tracks.flatMap((track, position): AudioLoadEdge[] => {
    if (track === undefined) return [];
    const laterLead = routed.trackLeads[position] - held.lookahead;
    return track.clips.flatMap(({ count, delay, ...clip }) => [
      {
        at: Math.max(0, clip.startLessOwnAndTrackLead - laterLead),
        ends: false,
        count,
        delay,
      },
      { at: clip.end, ends: true, count, delay },
    ]);
  });
  // Starts sort before ends at one position: a clip ending where another starts overlaps it.
  edges.sort((a, b) => a.at - b.at || Number(a.ends) - Number(b.ends));
  const peak = { effects, effectsAt: 0, delay, delayAt: 0 };
  for (const edge of edges) {
    const sign = edge.ends ? -1 : 1;
    effects += sign * edge.count;
    delay += sign * edge.delay;
    if (edge.ends) continue;
    if (effects > peak.effects) {
      peak.effects = effects;
      peak.effectsAt = edge.at;
    }
    if (delay > peak.delay) {
      peak.delay = delay;
      peak.delayAt = edge.at;
    }
  }
  const problems: string[] = [];
  if (peak.effects > MAX_AUDIO_EFFECTS)
    problems.push(
      `project has ${peak.effects} audio effects holding state at tick ${peak.effectsAt}; the maximum at once is ${MAX_AUDIO_EFFECTS}`,
    );
  const delayMs = Math.ceil(peak.delay / TICKS_PER_MS);
  if (delayMs > MAX_AUDIO_DELAY_MS)
    problems.push(
      `project audio effects hold ${delayMs} ms of delay at tick ${peak.delayAt}; the maximum at once is ${MAX_AUDIO_DELAY_MS} ms`,
    );
  return problems;
}

export function validTrackAudio(audio: unknown): boolean {
  if (audio === undefined) return true;
  return (
    isRecord(audio) &&
    validScalarAnimation(audio.gain, 0, MAX_GAIN) &&
    validScalarAnimation(audio.pan, -1, 1) &&
    validEffects(audio.effects) &&
    validSends(audio.sends)
  );
}

export function validMasterAudio(audio: unknown): boolean {
  if (audio === undefined) return true;
  if (!isRecord(audio)) return false;
  const limiter = audio.limiter;
  return (
    validScalarAnimation(audio.gain, 0, MAX_GAIN) &&
    validEffects(audio.effects) &&
    (limiter == null ||
      (isRecord(limiter) &&
        finiteNumber(limiter.threshold) &&
        limiter.threshold > 0 &&
        limiter.threshold <= MAX_GAIN &&
        positiveMs(limiter.release_ms)))
  );
}
