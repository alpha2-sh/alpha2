import {
  MAX_LATEX_BYTES,
  MAX_LATEX_FONT_SIZE,
  MAX_PDF_PAGES,
  MAX_SEQUENCE_FRAMES,
  MAX_TEXT_GENERATOR_FONT_SIZE,
} from "../generated/project-schema.js";
import {
  finiteNumber,
  isRecord,
  positive,
  safeInteger,
  validPaint,
  validRgba,
} from "./primitives.js";
import {
  fontSelection,
  invalidRunStyle,
  validTextContent,
  validTextStyle,
} from "./text.js";
import { shapeItemsIssue } from "./shapes.js";
import { layoutIssue } from "./layout.js";
import { validClipEffect } from "./effects.js";

/**
 * Whether a provider reads a file of the source's own. One that does not, such as LaTeX, holds its
 * content in its settings, so its source has an empty locator and no fingerprint. Mirrors
 * `ProviderSource::reads_file`.
 */
export function providerReadsFile(provider: {
  readonly format: string;
}): boolean {
  return provider.format !== "latex";
}

/** The kind of source a provider's media is. Mirrors `ProviderSource::kind`. */
export function providerKind(provider: {
  readonly format: string;
}): "image" | "video" {
  return ["svg", "exr", "latex", "pdf"].includes(provider.format)
    ? "image"
    : "video";
}

/** Mirrors `ProviderSource::kind` and `ProviderSource::is_valid`. */
export function validProvider(provider: unknown, kind: unknown): boolean {
  if (!isRecord(provider)) return false;
  if (provider.format === "svg" || provider.format === "exr")
    return kind === "image";
  if (provider.format === "animated_image") return kind === "video";
  if (provider.format === "latex") {
    const { latex, font_size: size, color } = provider;
    return (
      kind === "image" &&
      typeof latex === "string" &&
      latex.length > 0 &&
      new TextEncoder().encode(latex).length <= MAX_LATEX_BYTES &&
      finiteNumber(size) &&
      size > 0 &&
      size <= MAX_LATEX_FONT_SIZE &&
      (color == null || validRgba(color)) &&
      (provider.display == null || typeof provider.display === "boolean")
    );
  }
  if (provider.format === "pdf") {
    const { page, background } = provider;
    return (
      kind === "image" &&
      (page == null ||
        (Number.isInteger(page) &&
          (page as number) >= 1 &&
          (page as number) <= MAX_PDF_PAGES)) &&
      (background == null || validRgba(background))
    );
  }
  if (provider.format === "lottie")
    return (
      kind === "video" &&
      (provider.animation == null ||
        (typeof provider.animation === "string" &&
          provider.animation.length > 0))
    );
  if (provider.format !== "image_sequence" || kind !== "video") return false;
  const frames = provider.frames;
  if (!Array.isArray(frames) || frames.length === 0) return false;
  if (frames.length > MAX_SEQUENCE_FRAMES || frames[0] == null) return false;
  const present = frames.filter((frame) => frame != null);
  if (
    present.some((frame) => typeof frame !== "string" || frame.length === 0) ||
    new Set(present).size !== present.length
  )
    return false;
  return (
    present.length === frames.length ||
    (provider.missing != null && provider.missing !== "reject")
  );
}

/** Mirrors `MediaFingerprint::is_valid`: each recorded part well formed. */
export function validFingerprint(fingerprint: unknown): boolean {
  if (!isRecord(fingerprint)) return false;
  const hash = fingerprint.content_sha256;
  if (
    hash != null &&
    !(typeof hash === "string" && /^[0-9a-f]{64}$/.test(hash))
  )
    return false;
  const duration = fingerprint.duration_ticks;
  if (duration != null && !(safeInteger(duration) && duration >= 0))
    return false;
  const start = fingerprint.start_ticks;
  if (
    start != null &&
    !(
      safeInteger(start) &&
      start >= 0 &&
      (duration == null || start < duration)
    )
  )
    return false;
  if (fingerprint.color != null && !consistentColor(fingerprint.color))
    return false;
  const streams = fingerprint.streams;
  if (streams == null) return true;
  if (!isRecord(streams)) return false;
  const { video, audio } = streams;
  if (
    video != null &&
    !(isRecord(video) && positive(video.width) && positive(video.height))
  )
    return false;
  return (
    audio == null ||
    (isRecord(audio) && positive(audio.channels) && positive(audio.sample_rate))
  );
}

/** Mirrors `ColorMetadata::is_consistent`: HDR exactly when the transfer is PQ or HLG. */
export function consistentColor(color: unknown): boolean {
  if (!isRecord(color)) return true;
  const hdrTransfer = color.transfer === "pq" || color.transfer === "hlg";
  return (color.dynamic_range === "hdr") === hdrTransfer;
}

/** Mirrors the text run check of `Generator::validate`. */
export function generatorRunIssue(generator: unknown): number | undefined {
  if (
    !isRecord(generator) ||
    generator.type !== "text" ||
    !validGenerator(generator)
  )
    return undefined;
  const style = isRecord(generator.style) ? generator.style : {};
  return invalidRunStyle(generator.text, fontSelection(style));
}

export function validGenerator(generator: unknown): boolean {
  if (!isRecord(generator)) return false;
  if (generator.type === "fill") return validPaint(generator.paint);
  if (generator.type === "shapes")
    return shapeItemsIssue(generator.items) === undefined;
  if (generator.type === "layout")
    return layoutIssue(generator.root) === undefined;
  if (generator.type === "text")
    return (
      validTextContent(generator.text, new TextEncoder()) &&
      validTextStyle(generator.style ?? {}, MAX_TEXT_GENERATOR_FONT_SIZE)
    );
  if (generator.type === "effect") return validClipEffect(generator.effect);
  return false;
}

export function generatorEffect(
  generator: unknown,
): Record<string, unknown> | undefined {
  return isRecord(generator) &&
    generator.type === "effect" &&
    isRecord(generator.effect) &&
    validClipEffect(generator.effect)
    ? generator.effect
    : undefined;
}
