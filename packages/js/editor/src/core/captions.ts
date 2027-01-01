import type { CaptionCue, TextStyle, Track } from "alpha2/project";
import type { AssetDescriptor, Json } from "./document.js";
import type { Command } from "./commands.js";

/** The bin asset kind a subtitle file (SRT or WebVTT) imports as. */
export const CAPTIONS_ASSET_KIND = "captions";

/**
 * A subtitle file in the bin: its cues, as `parseCaptions` reads them. The cues live in the asset's
 * authoring data, so the asset needs no file to stay online. Inserting it adds one caption track.
 */
export function captionsAsset(
  id: string,
  name: string,
  cues: readonly CaptionCue[],
): AssetDescriptor {
  return {
    id,
    kind: CAPTIONS_ASSET_KIND,
    name,
    contentRevision: 0,
    authoring: { captions: { cues } } as unknown as Json,
  };
}

function isCueText(text: unknown): boolean {
  return (
    typeof text === "string" ||
    (Array.isArray(text) &&
      text.length > 0 &&
      text.every(
        (run) =>
          typeof run === "object" &&
          run !== null &&
          !Array.isArray(run) &&
          typeof (run as Record<string, unknown>).text === "string",
      ))
  );
}

/**
 * Whether `value` is a stored cue: text or text runs, and a non-empty range of safe-integer ticks.
 * The runs' own fields are checked when the cues are placed on a caption track.
 */
function isCaptionCue(value: unknown): value is CaptionCue {
  if (typeof value !== "object" || value === null || Array.isArray(value))
    return false;
  const { text, timeline_range: range } = value as Record<string, unknown>;
  if (typeof range !== "object" || range === null) return false;
  const { start, end } = range as Record<string, unknown>;
  return (
    isCueText(text) &&
    Number.isSafeInteger(start) &&
    Number.isSafeInteger(end) &&
    (start as number) >= 0 &&
    (start as number) < (end as number)
  );
}

/** A captions asset's `{ captions: { cues } }` cues, or `undefined` for anything else. */
function cuesOf(
  authoring: Json | undefined,
): readonly CaptionCue[] | undefined {
  const captions =
    typeof authoring === "object" &&
    authoring !== null &&
    !Array.isArray(authoring)
      ? (authoring as { captions?: unknown }).captions
      : undefined;
  const cues =
    typeof captions === "object" && captions !== null
      ? (captions as { cues?: unknown }).cues
      : undefined;
  return Array.isArray(cues) && cues.every(isCaptionCue) ? cues : undefined;
}

/**
 * Whether authoring data is the cues {@link captionsAsset} writes; `validateDocument` refuses a
 * captions asset with anything else.
 */
export function validCaptionsAuthoring(authoring: Json | undefined): boolean {
  return cuesOf(authoring) !== undefined;
}

/** A captions asset's cues; empty for any other asset or malformed authoring data. */
export function captionCues(
  asset: AssetDescriptor | undefined,
): readonly CaptionCue[] {
  if (asset?.kind !== CAPTIONS_ASSET_KIND) return [];
  return cuesOf(asset.authoring) ?? [];
}

/** Where a captions asset's last cue ends, in ticks from its start. */
export function captionsDuration(asset: AssetDescriptor | undefined): number {
  return captionCues(asset).reduce(
    (end, cue) => Math.max(end, cue.timeline_range.end),
    0,
  );
}

/**
 * The commands that put a captions asset on the timeline: one new caption track, every cue moved
 * `at` ticks later, in `style` when given. The track ID comes from `newId` (`crypto.randomUUID` by
 * default). Throws when the asset has no cues.
 */
export function captionTrackCommands(
  asset: AssetDescriptor,
  at: number,
  options: { newId?: () => string; style?: TextStyle } = {},
): { trackId: string; commands: Command[] } {
  const cues = captionCues(asset);
  if (!cues.length) throw Error(`${asset.name} has no captions to insert.`);
  const track: Track = {
    id: options.newId?.() ?? crypto.randomUUID(),
    name: asset.name.replace(/\.(srt|vtt)$/i, ""),
    kind: "caption",
    clips: [],
    captions: {
      ...(options.style ? { style: options.style } : {}),
      cues: cues.map((cue) => ({
        ...cue,
        timeline_range: {
          start: cue.timeline_range.start + at,
          end: cue.timeline_range.end + at,
        },
      })),
    },
  };
  return { trackId: track.id, commands: [{ type: "track.add", track }] };
}
