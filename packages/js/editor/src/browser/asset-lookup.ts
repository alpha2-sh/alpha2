import type { AssetDescriptor, EditorDocument } from "../core/document.js";

type Assets = EditorDocument["assets"];
type Sources = EditorDocument["project"]["sources"];

function keptWhileFrozen<T extends object, I>(build: (table: T) => I) {
  const kept = new WeakMap<T, I>();
  return (table: T): I => {
    const known = kept.get(table);
    if (known !== undefined) return known;
    const index = build(table);
    if (Object.isFrozen(table)) kept.set(table, index);
    return index;
  };
}

function firstBy<T>(
  entries: Iterable<T>,
  key: (entry: T) => string,
): ReadonlyMap<string, T> {
  const index = new Map<string, T>();
  for (const entry of entries)
    if (!index.has(key(entry))) index.set(key(entry), entry);
  return index;
}

/** The font assets of a document by file name without its extension; the first of a name wins. */
export const fontsByName = keptWhileFrozen((assets: Assets) =>
  firstBy<AssetDescriptor>(
    Object.values(assets).filter((asset) => asset.kind === "font"),
    (font) => font.name.replace(/\.[^.]+$/, ""),
  ),
);

/** The sources of a project by id. */
export const sourcesById = keptWhileFrozen((sources: Sources) =>
  firstBy(sources, (source) => source.id),
);
