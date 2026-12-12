/**
 * `--shard i/N`: 1-based `index` of `count`.
 *
 * @param {string | undefined} value
 * @returns {{ index: number, count: number }}
 */
export function parseShard(value) {
  const match = /^(\d+)\/(\d+)$/.exec(value ?? "");
  const index = Number(match?.[1]);
  const count = Number(match?.[2]);
  if (!match || count < 1 || index < 1 || index > count) {
    throw new Error(
      `--shard takes i/N with 1 <= i <= N, got ${value ?? "nothing"}`,
    );
  }
  return { index, count };
}

/**
 * The items of `items` shard `shard` runs: every `count`th, from the `index`th.
 *
 * @template T
 * @param {T[]} items
 * @param {{ index: number, count: number } | null} shard
 * @returns {T[]}
 */
export function inShard(items, shard) {
  return shard === null
    ? items
    : items.filter((_, at) => at % shard.count === shard.index - 1);
}
