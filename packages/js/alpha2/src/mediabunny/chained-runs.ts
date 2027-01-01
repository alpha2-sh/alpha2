export interface DecodedRun<Sample> {
  readonly samples: AsyncGenerator<Sample, void, unknown>;
  place(sample: Sample): Sample | undefined;
}

export function chainedRuns<Sample>(
  open: (
    index: number,
  ) => DecodedRun<Sample> | null | Promise<DecodedRun<Sample> | null>,
): AsyncGenerator<Sample, void, unknown> {
  let index = 0;
  let run: DecodedRun<Sample> | null | undefined;
  let isOver = false;
  const ended = { done: true, value: undefined } as const;
  const end = async (): Promise<void> => {
    isOver = true;
    await run?.samples.return();
  };
  const next = async (): Promise<IteratorResult<Sample, void>> => {
    while (!isOver) {
      run ??= await open(index);
      if (run === null) break;
      if (isOver) {
        await run.samples.return();
        break;
      }
      const result = await run.samples.next();
      if (result.done === true) {
        run = undefined;
        index += 1;
        continue;
      }
      const value = run.place(result.value);
      if (value !== undefined) return { done: false, value };
    }
    isOver = true;
    return ended;
  };
  // ECMAScript holds the `return` of an async generator back until its pending `next` ends, which a
  // stalled decoder never does.
  return {
    next,
    return: async () => {
      await end();
      return ended;
    },
    throw: async (error) => {
      await end();
      throw error;
    },
    [Symbol.asyncIterator]() {
      return this;
    },
  };
}
