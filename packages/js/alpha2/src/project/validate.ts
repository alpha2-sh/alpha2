import {
  MAX_CANVAS_DIMENSION,
  MAX_CANVAS_PIXELS,
  MAX_CLIPS,
  MAX_CLIPS_PER_TRACK,
  MAX_COMPOSITION_NODES,
  MAX_COMPOSITIONS,
  MAX_DATA_ID_BYTES,
  MAX_DATA_LABEL_BYTES,
  MAX_HDR_PEAK_NITS,
  MAX_PROJECT_JSON_BYTES,
  MAX_SAMPLE_RATE,
  MAX_SHUTTER_ANGLE_DEGREES,
  MAX_SHUTTER_PHASE_DEGREES,
  MAX_SHUTTER_SAMPLES,
  MAX_TRACKS,
  MAX_TRANSITIONS_PER_TRACK,
  MIN_HDR_PEAK_NITS,
  MIN_SAMPLE_RATE,
  MIN_SHUTTER_SAMPLES,
  type Composition,
  type EffectResource,
  type MediaSource,
  type Project,
  type Track,
} from "../generated/project-schema.js";
import { readJsonText, type JsonSpelling } from "../json-text.js";
import { dataProblems, validMadeByPlugin } from "../project-data.js";
import { exceedsParseBudget, shapeProblems, TOO_DEEP } from "./schema.js";
import {
  immutable,
  isRecord,
  positiveInteger,
  rangeStart,
  sealed,
  text,
  validRange,
  validRgb,
  type Canvas,
  sameReads,
  sourceKind,
} from "./primitives.js";
import {
  isAdjustment,
  matteProblems,
  trackProblems,
  type Catalog,
} from "./tracks.js";
import {
  compositionExpansion,
  checkComposition,
  compositionUsingItself,
  frameEdges,
  frameNodesOver,
  shiftedClipReads,
  type FrameEdge,
} from "./compositions.js";
import {
  audioEffectProblems,
  busProblems,
  routedAudio,
  trackAudioLoad,
  validMasterAudio,
  type TrackAudioLoad,
} from "./audio.js";
import {
  builtinControlTargets,
  builtinEffectProblem,
  builtinParamRule,
  type BuiltinControl,
} from "./effects.js";
import {
  consistentColor,
  generatorEffect,
  generatorRunIssue,
  providerReadsFile,
  validFingerprint,
  validGenerator,
  validProvider,
} from "./generators.js";
import { generatorShapeIssue, shapeProblem } from "./shapes.js";
import {
  generatorImageIssue,
  generatorLayoutIssue,
  layoutProblem,
} from "./layout.js";

/**
 * Structural problems found without opening any media, mirroring the engine's checks so an editor
 * can reject a document before loading it. The engine still re-validates on load.
 *
 * Shape problems (types, required fields, enum values, unknown fields) are reported alone, as the
 * engine's parser stops there. A document over a count limit reports only its counts. Otherwise the
 * model's invariants are checked in time linear in the document.
 *
 * Never throws; returns an empty array for a valid document. JSON spelling (repeated keys, `1920.0`
 * for an integer) is invisible to an object; use {@link validateProjectJson} for text.
 */
export function validateProject(project: Project): string[] {
  return projectProblems(project, undefined);
}

function projectProblems(
  project: Project,
  spelling: JsonSpelling | undefined,
): string[] {
  // Only objects can share parts with a document validated before.
  const reuse = spelling === undefined;
  const { problems: shape, read } = shapeProblems(project, spelling, reuse);
  if (shape.length > 0) return shape;
  // Float fields are read as 32-bit, as the engine does. Problems are always worded by a full walk.
  if (reuse && invariantsHold(read)) return [];
  return invariantProblems(read);
}

function invariantProblems(value: unknown): string[] {
  const project = value as Project;
  if (!isRecord(project)) return ["project must be an object"];
  const problems = headerProblems(project);
  const list = <T>(
    value: unknown,
    what: string,
    required: boolean,
  ): readonly T[] => {
    if (Array.isArray(value)) return value as readonly T[];
    if (required || value !== undefined)
      problems.push(`${what} must be an array`);
    return [];
  };

  const sourceList = list<MediaSource>(project.sources, "sources", true);
  const compositionList = list<Composition>(
    project.compositions,
    "compositions",
    false,
  );
  const timeline = isRecord(project.timeline) ? project.timeline : undefined;
  if (timeline === undefined) problems.push("timeline must be an object");
  const tracks = list<Track>(
    timeline?.tracks,
    "timeline.tracks",
    timeline !== undefined,
  );
  // Like the engine, refuse over-count documents before reading what the counts hold.
  const counts = countProblems(sourceList, compositionList, tracks);
  if (counts.length > 0) {
    for (const problem of counts) problems.push(problem);
    return problems;
  }

  const resourceList = list<EffectResource>(
    project.effect_resources,
    "effect_resources",
    false,
  );
  const catalog = catalogOf(
    sourceList,
    resourceList,
    compositionList,
    canvasOf(project),
  );
  for (const problem of catalog.problems) problems.push(problem);

  const trackIds = new Set<string>();
  const clipIds = new Set<string>();
  for (const track of tracks) {
    if (!isRecord(track)) {
      problems.push("each track must be an object");
      continue;
    }
    const trackId = text(track.id);
    if (trackId.length === 0) problems.push("track id must not be empty");
    if (trackIds.has(trackId)) problems.push(`duplicate track id ${trackId}`);
    trackIds.add(trackId);
    for (const problem of trackProblems(track, catalog, clipIds, false))
      problems.push(problem);
  }
  for (const problem of matteProblems(tracks, catalog.sources))
    problems.push(problem);
  for (const problem of projectDataProblems(project)) problems.push(problem);
  if (catalog.inlined !== undefined) {
    const frame = frameNodesOver(
      tracks.map((track) =>
        frameEdges(track, catalog.sources, catalog.inlined!),
      ),
    );
    if (frame !== undefined) problems.push(frame);
  }
  const loads = tracks.map(trackAudioLoad);
  for (const problem of busProblems(project.audio, tracks))
    problems.push(problem);
  const routed = routedAudio(project.audio, loads);
  for (const problem of routed.problems) problems.push(problem);
  for (const problem of audioEffectProblems(project.audio, loads, routed))
    problems.push(problem);
  return problems;
}

function projectDataProblems(project: Project): string[] {
  return dataProblems(
    project as unknown as Record<string, unknown>,
    (id, name) => builtinParamRule(id, name)?.type,
    validFingerprint,
    sealed,
  );
}

function headerProblems(project: Project): string[] {
  const problems: string[] = [];
  if (text(project.id).length === 0)
    problems.push("project id must not be empty");
  if (!isRecord(project.settings)) {
    problems.push("settings must be an object");
  } else {
    const { width, height, frame_rate, sample_rate, background } =
      project.settings;
    if (!positiveInteger(width) || !positiveInteger(height)) {
      problems.push("settings must have a positive integer size");
    } else if (width > MAX_CANVAS_DIMENSION || height > MAX_CANVAS_DIMENSION) {
      problems.push(`canvas edges must not exceed ${MAX_CANVAS_DIMENSION}`);
    } else if (width * height > MAX_CANVAS_PIXELS) {
      problems.push(`canvas must not exceed ${MAX_CANVAS_PIXELS} pixels`);
    }
    if (
      !isRecord(frame_rate) ||
      !positiveInteger(frame_rate.num) ||
      !positiveInteger(frame_rate.den)
    ) {
      problems.push("frame_rate must be a positive rational");
    }
    if (
      !positiveInteger(sample_rate) ||
      sample_rate < MIN_SAMPLE_RATE ||
      sample_rate > MAX_SAMPLE_RATE
    ) {
      problems.push(
        `sample_rate must be within ${MIN_SAMPLE_RATE}..=${MAX_SAMPLE_RATE}`,
      );
    }
    if (background !== undefined && !validRgb(background)) {
      problems.push("background must be an RGB color within 0..=1");
    }
    const peak = project.settings.color?.hdr_peak_nits;
    if (
      peak !== undefined &&
      !(
        Number.isInteger(peak) &&
        peak >= MIN_HDR_PEAK_NITS &&
        peak <= MAX_HDR_PEAK_NITS
      )
    ) {
      problems.push(
        `the HDR peak must be within ${MIN_HDR_PEAK_NITS}..=${MAX_HDR_PEAK_NITS} nits`,
      );
    }
    const shutter = shutterProblem(project.settings.shutter);
    if (shutter !== undefined) problems.push(shutter);
  }
  if (!validMasterAudio(project.audio)) {
    problems.push("the project master bus is invalid");
  }
  return problems;
}

/** Mirrors `Shutter::validate`. */
function shutterProblem(shutter: unknown): string | undefined {
  if (!isRecord(shutter)) return undefined;
  const angle = Math.fround(Number(shutter.angle_degrees ?? 180));
  const phase = Math.fround(Number(shutter.phase_degrees ?? -90));
  const samples = shutter.samples ?? 16;
  if (!(angle > 0 && angle <= MAX_SHUTTER_ANGLE_DEGREES)) {
    return `the shutter angle must be above 0 and at most ${MAX_SHUTTER_ANGLE_DEGREES} degrees`;
  }
  if (!(
    phase >= -MAX_SHUTTER_PHASE_DEGREES && phase <= MAX_SHUTTER_PHASE_DEGREES
  )) {
    return `the shutter phase must be within -${MAX_SHUTTER_PHASE_DEGREES}..=${MAX_SHUTTER_PHASE_DEGREES} degrees`;
  }
  if (!(
    typeof samples === "number" &&
    Number.isInteger(samples) &&
    samples >= MIN_SHUTTER_SAMPLES &&
    samples <= MAX_SHUTTER_SAMPLES &&
    Number.isInteger(Math.log2(samples))
  )) {
    return `the shutter samples must be a power of two from ${MIN_SHUTTER_SAMPLES} to ${MAX_SHUTTER_SAMPLES}`;
  }
  return undefined;
}

function canvasOf(project: Project): Canvas {
  const settings: Record<string, unknown> = isRecord(project.settings)
    ? project.settings
    : {};
  return [Number(settings.width), Number(settings.height)];
}

const utf8Encoder = new TextEncoder();

function utf8Bytes(value: string): number {
  return utf8Encoder.encode(value).length;
}

/** Mirrors `SourceMadeBy::is_valid`. */
function validSourceMadeBy(madeBy: unknown): boolean {
  if (!isRecord(madeBy)) return false;
  if (
    typeof madeBy.processor !== "string" ||
    madeBy.processor.length === 0 ||
    utf8Bytes(madeBy.processor) > MAX_DATA_LABEL_BYTES
  )
    return false;
  if (!positiveInteger(madeBy.version)) return false;
  if (
    madeBy.output != null &&
    (typeof madeBy.output !== "string" ||
      madeBy.output.length === 0 ||
      utf8Bytes(madeBy.output) > MAX_DATA_ID_BYTES)
  )
    return false;
  if (
    madeBy.source_id != null &&
    (typeof madeBy.source_id !== "string" || madeBy.source_id.length === 0)
  )
    return false;
  if (
    madeBy.range != null &&
    (!validRange(madeBy.range) || rangeStart(madeBy.range) < 0)
  )
    return false;
  if (
    madeBy.input_fingerprint != null &&
    !validFingerprint(madeBy.input_fingerprint)
  )
    return false;
  if (madeBy.plugin != null && !validMadeByPlugin(madeBy.plugin)) return false;
  return true;
}

function catalogOf(
  sourceList: readonly MediaSource[],
  resourceList: readonly EffectResource[],
  compositionList: readonly Composition[],
  canvas: Canvas,
): Catalog {
  const problems: string[] = [];
  const sources = new Map(
    sourceList.map((source) => [
      text(isRecord(source) ? source.id : ""),
      source as unknown,
    ]),
  );
  if (sources.size !== sourceList.length) {
    problems.push("source ids must be unique");
  }
  const effectResources = new Set(
    resourceList.map((resource) => text(isRecord(resource) ? resource.id : "")),
  );
  for (const source of sourceList) {
    if (!isRecord(source)) {
      problems.push("each source must be an object");
      continue;
    }
    const sourceId = text(source.id);
    if (sourceId.length === 0) problems.push("source id must not be empty");
    if (source.kind === "adjustment") {
      if (
        text(source.locator).length > 0 ||
        source.generator != null ||
        source.composition != null ||
        source.color_metadata != null ||
        source.fingerprint != null ||
        source.provider != null ||
        source.made_by != null ||
        source.has_audio === true
      ) {
        problems.push(
          `source ${sourceId} is not a valid adjustment source: it has only an id and its kind`,
        );
      }
      continue;
    }
    if (
      source.fingerprint != null &&
      (source.kind === "generated" || !validFingerprint(source.fingerprint))
    ) {
      problems.push(`source ${sourceId} has an invalid fingerprint`);
    }
    if (
      source.made_by != null &&
      (source.kind === "generated" || !validSourceMadeBy(source.made_by))
    ) {
      problems.push(`source ${sourceId} has an invalid made_by`);
    }
    if (
      source.color_metadata != null &&
      !consistentColor(source.color_metadata)
    ) {
      problems.push(
        `source ${sourceId} declares a dynamic range its transfer contradicts`,
      );
    }
    if (
      source.provider != null &&
      (source.has_audio === true ||
        !validProvider(source.provider, source.kind))
    ) {
      problems.push(`source ${sourceId} has an invalid provider`);
    }
    if (source.kind === "composition") {
      if (
        text(source.composition).length === 0 ||
        source.generator != null ||
        text(source.locator).length > 0 ||
        source.color_metadata != null ||
        source.fingerprint != null ||
        source.provider != null ||
        source.made_by != null ||
        source.has_audio === true
      ) {
        problems.push(`source ${sourceId} is not a valid composition source`);
      }
    } else if (source.composition != null) {
      problems.push(`source ${sourceId} is not a valid composition source`);
    } else if (source.kind === "generated") {
      const issue = generatorShapeIssue(source.generator);
      const layout = generatorLayoutIssue(source.generator, canvas);
      const image = generatorImageIssue(source.generator, undefined);
      const effect = generatorEffect(source.generator);
      const builtin = builtinEffectProblem(effect, "generator", undefined);
      if (issue) {
        problems.push(shapeProblem(`source ${sourceId}`, issue));
      } else if (layout) {
        problems.push(layoutProblem(`source ${sourceId}`, layout));
      } else if (image) {
        problems.push(layoutProblem(`source ${sourceId}`, image));
      } else if (generatorRunIssue(source.generator) !== undefined) {
        problems.push(
          `source ${sourceId} has text run ${generatorRunIssue(source.generator)} with a style out of range`,
        );
      } else if (effect && builtin !== undefined) {
        problems.push(
          `effect ${text(effect.id)} in source ${sourceId} ${builtin}`,
        );
      } else if (
        !validGenerator(source.generator) ||
        text(source.locator).length > 0 ||
        source.color_metadata != null ||
        source.has_audio === true
      ) {
        problems.push(`source ${sourceId} has an invalid generator`);
      } else if (effect && isRecord(effect.resources)) {
        const missing = Object.values(effect.resources).find(
          (resource) => !effectResources.has(text(resource)),
        );
        if (missing !== undefined) {
          problems.push(
            `source ${sourceId} references unknown effect resource ${text(missing)}`,
          );
        }
      }
    } else if (source.generator != null) {
      problems.push(`source ${sourceId} has an invalid generator`);
    } else if (
      isRecord(source.provider) &&
      typeof source.provider.format === "string" &&
      !providerReadsFile({ format: source.provider.format })
    ) {
      // Mirrors `validate_fileless_source`.
      if (text(source.locator).length > 0 || source.fingerprint != null) {
        problems.push(`source ${sourceId} has an invalid provider`);
      }
    } else if (text(source.locator).length === 0) {
      problems.push(`source ${sourceId} has an empty locator`);
    } else if (source.kind === "image" && source.has_audio === true) {
      problems.push(`source ${sourceId} is a still image and has no audio`);
    }
  }

  if (effectResources.size !== resourceList.length) {
    problems.push("effect resource ids must be unique");
  }
  for (const resource of resourceList) {
    if (
      !isRecord(resource) ||
      text(resource.id).length === 0 ||
      resource.kind !== "lut3d" ||
      text(resource.locator).length === 0
    ) {
      problems.push(
        "each effect resource must have an id, supported kind, and locator",
      );
    }
  }

  const compositions = new Set(
    compositionList.map((composition) =>
      text(isRecord(composition) ? composition.id : ""),
    ),
  );
  if (compositions.size !== compositionList.length) {
    problems.push("composition ids must be unique");
  }
  const compositionsById = new Map<string, Record<string, unknown>>();
  for (const composition of compositionList)
    if (isRecord(composition))
      compositionsById.set(text(composition.id), composition);
  const controlNames = new Map<Record<string, unknown>, ReadonlySet<string>>();
  const controlNamesOf = (
    target: Record<string, unknown>,
  ): ReadonlySet<string> => {
    let names = controlNames.get(target);
    if (names === undefined) {
      names = new Set(
        (Array.isArray(target.controls) ? target.controls : []).map(
          (control: unknown) => text(isRecord(control) ? control.name : ""),
        ),
      );
      controlNames.set(target, names);
    }
    return names;
  };
  const builtinControls = new Map<
    Record<string, unknown>,
    ReadonlyMap<string, BuiltinControl>
  >();
  const builtinControlsOf = (
    target: Record<string, unknown>,
  ): ReadonlyMap<string, BuiltinControl> => {
    let found = builtinControls.get(target);
    if (found === undefined) {
      found = builtinControlTargets(target);
      builtinControls.set(target, found);
    }
    return found;
  };
  for (const composition of compositionList) {
    const found = checkComposition(composition, {
      sources,
      effectResources,
      compositions: compositionsById,
      controlNamesOf,
      builtinControlsOf,
      canvas,
    });
    for (const problem of found) problems.push(problem);
  }
  for (const [sourceId, source] of sources)
    if (
      isRecord(source) &&
      source.composition != null &&
      !compositions.has(text(source.composition))
    )
      problems.push(`source ${sourceId} is not a valid composition source`);
  const looping = compositionUsingItself(compositionsById, sources);
  let inlined: ReadonlyMap<string, number> | undefined;
  if (looping !== undefined)
    problems.push(`composition ${looping} uses itself`);
  else {
    const expansion = compositionExpansion(compositionsById, sources);
    if (expansion.problem !== undefined) problems.push(expansion.problem);
    else inlined = expansion.nodes;
  }
  return {
    problems,
    sources,
    effectResources,
    compositions,
    inlined,
    shiftedClipReads: shiftedClipReads(compositionsById),
  };
}

const catalogs = new WeakMap<
  object,
  {
    resources: unknown;
    compositions: unknown;
    canvas: Canvas;
    catalog: Catalog;
  }
>();

const trackSummaries = new WeakMap<object, TrackSummary>();

function catalogFor(
  sources: unknown,
  resources: unknown,
  compositions: unknown,
  canvas: Canvas,
): Catalog {
  const reusable =
    typeof sources === "object" &&
    sources !== null &&
    immutable.has(sources) &&
    sealed(resources) &&
    sealed(compositions);
  if (reusable) {
    const known = catalogs.get(sources);
    if (
      known !== undefined &&
      known.resources === resources &&
      known.compositions === compositions &&
      known.canvas[0] === canvas[0] &&
      known.canvas[1] === canvas[1]
    )
      return known.catalog;
  }
  const catalog = catalogOf(
    Array.isArray(sources) ? sources : [],
    Array.isArray(resources) ? resources : [],
    Array.isArray(compositions) ? compositions : [],
    canvas,
  );
  if (reusable && catalog.problems.length === 0)
    catalogs.set(sources, { resources, compositions, canvas, catalog });
  return catalog;
}

/** What the cross-track checks read of a track that passed `trackProblems`. */
interface TrackSummary {
  readonly reads: CatalogReads;
  readonly kind: unknown;
  readonly clips: readonly Record<string, unknown>[];
  readonly ids: readonly string[];
  readonly mattes: readonly { readonly id: string; readonly source: string }[];
  readonly joined: ReadonlySet<string>;
  readonly frames: readonly FrameEdge[];
  readonly audio: TrackAudioLoad | undefined;
  // Built lazily when a matte is looked up.
  byId?: ReadonlyMap<string, Record<string, unknown>>;
}

interface CatalogReads {
  readonly sources: ReadonlySet<string>;
  readonly compositions: ReadonlySet<string>;
  readonly resources: ReadonlySet<string>;
  readonly values: readonly unknown[];
}

function catalogValues(
  { sources, compositions, resources }: Omit<CatalogReads, "values">,
  catalog: Catalog,
): unknown[] {
  const values: unknown[] = [];
  const composition = (id: string) =>
    values.push(
      catalog.compositions.has(id),
      catalog.shiftedClipReads.has(id),
      catalog.inlined?.get(id),
    );
  for (const id of sources) {
    const source = catalog.sources.get(id);
    values.push(sourceKind(catalog.sources, id));
    if (isRecord(source) && source.composition != null) {
      values.push(source.composition);
      composition(text(source.composition));
    }
  }
  for (const id of compositions) composition(id);
  for (const id of resources) values.push(catalog.effectResources.has(id));
  return values;
}

function readsOf(
  clips: readonly Record<string, unknown>[],
  transitions: readonly unknown[],
  catalog: Catalog,
): CatalogReads {
  const sources = new Set<string>();
  const compositions = new Set<string>();
  const resources = new Set<string>();
  for (const clip of clips) {
    sources.add(text(clip.source_id));
    if (isRecord(clip.composition)) compositions.add(text(clip.composition.id));
  }
  for (const transition of transitions)
    if (
      isRecord(transition) &&
      isRecord(transition.effect) &&
      isRecord(transition.effect.resources)
    )
      for (const id of Object.values(transition.effect.resources))
        resources.add(text(id));
  const named = { sources, compositions, resources };
  return { ...named, values: catalogValues(named, catalog) };
}

function summaryOf(
  track: Record<string, unknown>,
  catalog: Catalog,
): TrackSummary | undefined {
  const known = trackSummaries.get(track);
  if (
    known !== undefined &&
    sameReads(known.reads.values, catalogValues(known.reads, catalog))
  )
    return known;
  const ids = new Set<string>();
  if (trackProblems(track, catalog, ids, true).length > 0) return undefined;
  const clips = (Array.isArray(track.clips) ? track.clips : []) as Record<
    string,
    unknown
  >[];
  const transitions = (
    Array.isArray(track.transitions) ? track.transitions : []
  ) as unknown[];
  const video = track.kind === "video";
  const joined = new Set<string>();
  if (video)
    for (const transition of transitions) {
      if (!isRecord(transition)) continue;
      joined.add(text(transition.from_clip));
      joined.add(text(transition.to_clip));
    }
  const summary: TrackSummary = {
    reads: readsOf(clips, transitions, catalog),
    kind: track.kind,
    clips,
    ids: [...ids],
    mattes: video
      ? clips
          .filter((clip) => clip.matte != null)
          .map((clip) => ({
            id: text(clip.id),
            source: isRecord(clip.matte) ? text(clip.matte.source) : "",
          }))
      : [],
    joined,
    frames: frameEdges(track, catalog.sources, catalog.inlined!),
    audio: trackAudioLoad(track),
  };
  if (immutable.has(track)) trackSummaries.set(track, summary);
  return summary;
}

// Must agree exactly with `invariantProblems` finding none, reusing cached passes.
function invariantsHold(value: unknown): boolean {
  if (!isRecord(value)) return false;
  const project = value as unknown as Project;
  if (headerProblems(project).length > 0) return false;
  const tracks = project.timeline?.tracks;
  if (
    !Array.isArray(project.sources) ||
    !Array.isArray(tracks) ||
    (project.compositions !== undefined &&
      !Array.isArray(project.compositions)) ||
    (project.effect_resources !== undefined &&
      !Array.isArray(project.effect_resources))
  )
    return false;
  if (
    countProblems(project.sources, project.compositions ?? [], tracks).length >
    0
  )
    return false;
  const catalog = catalogFor(
    project.sources,
    project.effect_resources,
    project.compositions,
    canvasOf(project),
  );
  if (catalog.problems.length > 0) return false;
  const trackIds = new Set<string>();
  const summaries: TrackSummary[] = [];
  for (const track of tracks as unknown[]) {
    if (!isRecord(track)) return false;
    const trackId = text(track.id);
    if (trackId.length === 0 || trackIds.has(trackId)) return false;
    trackIds.add(trackId);
    const summary = summaryOf(track, catalog);
    if (summary === undefined) return false;
    summaries.push(summary);
  }
  const loads = summaries.map((summary) => summary.audio);
  const routed = routedAudio(project.audio, loads);
  return (
    clipIdsUnique(summaries) &&
    mattesHold(summaries, catalog.sources) &&
    projectDataProblems(project).length === 0 &&
    frameNodesOver(summaries.map((summary) => summary.frames)) === undefined &&
    busProblems(project.audio, tracks).length === 0 &&
    routed.problems.length === 0 &&
    audioEffectProblems(project.audio, loads, routed).length === 0
  );
}

// The last set of tracks found to share no clip id, so a later call checks only new tracks.
// Successive editor projects share most tracks.
let distinctTracks:
  | {
      readonly members: ReadonlySet<TrackSummary>;
      readonly owners: ReadonlyMap<string, TrackSummary>;
    }
  | undefined;

function clipIdsUnique(summaries: readonly TrackSummary[]): boolean {
  let total = 0;
  let holding = 0;
  for (const summary of summaries) {
    total += summary.ids.length;
    if (summary.ids.length > 0) holding += 1;
  }
  if (holding <= 1) return true;
  const known = distinctTracks;
  const present = new Set(summaries);
  if (known !== undefined && present.size === summaries.length) {
    const added = summaries.filter((summary) => !known.members.has(summary));
    let count = 0;
    for (const summary of added) count += summary.ids.length;
    if (count * 2 <= total) {
      // A track's own ids are distinct, so only two or more new tracks can collide.
      const seen = added.length > 1 ? new Set<string>() : undefined;
      for (const summary of added)
        for (const id of summary.ids) {
          const owner = known.owners.get(id);
          if (owner !== undefined && present.has(owner)) return false;
          if (seen !== undefined) {
            if (seen.has(id)) return false;
            seen.add(id);
          }
        }
      return true;
    }
  }
  const owners = new Map<string, TrackSummary>();
  for (const summary of summaries)
    for (const id of summary.ids) {
      if (owners.has(id)) return false;
      owners.set(id, summary);
    }
  distinctTracks = { members: present, owners };
  return true;
}

// Must agree with `matteProblems` for a project whose clip ids are distinct.
function mattesHold(
  summaries: readonly TrackSummary[],
  sources: Catalog["sources"],
): boolean {
  const video = summaries.filter((summary) => summary.kind === "video");
  for (const summary of video)
    for (const { id, source } of summary.mattes) {
      if (source === id) return false;
      let target: Record<string, unknown> | undefined;
      for (const other of video) {
        other.byId ??= new Map(
          other.clips.map((clip) => [text(clip.id), clip]),
        );
        target ??= other.byId.get(source);
      }
      if (
        target === undefined ||
        target.matte != null ||
        isAdjustment(sources.get(text(target.source_id))) ||
        video.some((other) => other.joined.has(source))
      )
        return false;
    }
  return true;
}

// Nested lists are counted only when the top-level counts are within limits.
function countProblems(
  sources: readonly unknown[],
  compositions: readonly unknown[],
  tracks: readonly unknown[],
): string[] {
  const problems: string[] = [];
  if (sources.length > MAX_CLIPS)
    problems.push(`project must not contain more than ${MAX_CLIPS} sources`);
  if (tracks.length > MAX_TRACKS)
    problems.push(`project must not contain more than ${MAX_TRACKS} tracks`);
  if (compositions.length > MAX_COMPOSITIONS)
    problems.push(
      `project must not contain more than ${MAX_COMPOSITIONS} compositions`,
    );
  if (problems.length > 0) return problems;
  for (const composition of compositions)
    if (
      isRecord(composition) &&
      Array.isArray(composition.nodes) &&
      composition.nodes.length > MAX_COMPOSITION_NODES
    )
      problems.push(`composition ${text(composition.id)} has too many nodes`);
  let clips = 0;
  for (const track of tracks) {
    if (!isRecord(track)) continue;
    const trackId = text(track.id);
    const count = (value: unknown): number =>
      Array.isArray(value) ? value.length : 0;
    clips += count(track.clips);
    if (count(track.clips) > MAX_CLIPS_PER_TRACK)
      problems.push(`track ${trackId} has too many clips`);
    if (count(track.transitions) > MAX_TRANSITIONS_PER_TRACK)
      problems.push(`track ${trackId} has too many transitions`);
    const cues = count(isRecord(track.captions) ? track.captions.cues : 0);
    if (cues > MAX_CLIPS_PER_TRACK)
      problems.push(
        `track ${trackId} has ${cues} caption cues; the maximum is ${MAX_CLIPS_PER_TRACK}`,
      );
  }
  if (clips > MAX_CLIPS)
    problems.push(`project must not contain more than ${MAX_CLIPS} clips`);
  return problems;
}

/**
 * Like {@link validateProject}, but also reports what only the text shows: size over
 * {@link MAX_PROJECT_JSON_BYTES}, repeated fields, integers spelled with a fraction or exponent
 * (`1920.0`, `1.92e3`, `-0`), and nesting deeper than 127 levels. Hosts that pass the engine a
 * string should validate the string. Never throws; malformed JSON is reported.
 */
export function validateProjectJson(json: string): string[] {
  if (exceedsParseBudget(json)) {
    const bytes = new TextEncoder().encode(json).length;
    return [
      `project JSON is ${bytes} bytes, over the ${MAX_PROJECT_JSON_BYTES} byte limit`,
    ];
  }
  // `JSON.parse` supplies the error message; `readJsonText` assumes valid JSON.
  try {
    JSON.parse(json);
  } catch (error) {
    return [
      `project JSON is malformed: ${error instanceof Error ? error.message : String(error)}`,
    ];
  }
  const read = readJsonText(json);
  if (read === undefined) {
    return [TOO_DEEP];
  }
  return projectProblems(read.value as Project, read.spelling);
}
