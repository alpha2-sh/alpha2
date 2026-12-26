// Fonts caption tracks draw with, in fallback order. The engine rasterizes captions from these
// files, so preview and every export draw the same pixels. Fonts are not part of the document.

/**
 * Replaces an engine registry's caption fonts with `fonts`, in order. A font the engine cannot
 * parse is left out and the rest, built-in fallbacks included, still register. Returns what was
 * left out as `{ font, error }`.
 */
export function registerCaptionFonts(registry, fonts) {
  registry.clearFonts();
  const refused = [];
  for (const font of fonts) {
    try {
      // wasm-bindgen takes the bytes by copy.
      registry.addFont(font.name, font.bytes, font.faceIndex);
    } catch (error) {
      refused.push({ font, error });
    }
  }
  return refused;
}
