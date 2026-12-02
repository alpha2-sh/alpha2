const isSplit = (variant) => variant?.properties?.mode?.const === "split";

/**
 * `schema` with the `split` value mode of each generic in `generics` (schemars names an instance
 * `Name_Arg`) made the same on all of its instances: its widest channel count, added where an
 * instance lacks the mode. The input is not changed.
 *
 * @param {{ $defs?: Record<string, any> }} schema
 * @param {Set<string>} generics
 */
export function withWidestSplit(schema, generics) {
  const copy = structuredClone(schema);
  const defs = copy.$defs ?? {};
  const instances = new Map();
  for (const name of Object.keys(defs)) {
    const base = name.split("_", 1)[0];
    if (!name.includes("_") || !generics.has(base)) continue;
    if (!instances.has(base)) instances.set(base, []);
    instances.get(base).push(defs[name]);
  }
  for (const list of instances.values()) {
    const found = list.flatMap((def) => {
      const variants = def.oneOf ?? def.anyOf ?? [];
      const index = variants.findIndex(isSplit);
      return index < 0 ? [] : [{ index, variant: variants[index] }];
    });
    if (found.length === 0) continue;
    const widest = structuredClone(found[0].variant);
    const channels = widest.properties.channels;
    channels.minItems = Math.min(
      ...found.map(({ variant }) => variant.properties.channels.minItems),
    );
    channels.maxItems = Math.max(
      ...found.map(({ variant }) => variant.properties.channels.maxItems),
    );
    for (const def of list) {
      const variants = def.oneOf ?? def.anyOf;
      const index = variants.findIndex(isSplit);
      if (index < 0)
        variants.splice(found[0].index, 0, structuredClone(widest));
      else variants[index] = structuredClone(widest);
    }
  }
  return copy;
}
