import type { BrowserBridge } from "../../editor/src/browser/types.js";

export const animations = (
  bridge: BrowserBridge,
  id: string,
): readonly string[] => bridge.getAsset(id)?.report?.items ?? [];

export const missingFonts = (bridge: BrowserBridge, id: string): boolean =>
  (bridge.getAsset(id)?.report?.diagnostics ?? []).some(
    ({ kind }) => kind === "missing_font",
  );

export const streams = (bridge: BrowserBridge, id: string): number =>
  bridge.getAsset(id)?.audioStreams?.length ?? 0;
