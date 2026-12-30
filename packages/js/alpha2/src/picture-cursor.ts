import { TICKS_PER_SECOND } from "./generated/project-schema.js";

const READ_ON_TICKS = 2n * BigInt(TICKS_PER_SECOND);
const FIRST_LOOK_BACK_TICKS = BigInt(TICKS_PER_SECOND);
const BEHIND_BYTES = 128 * 1024 * 1024;

export interface DecodedPicture {
  close(): void;
}

export interface PictureRun<S extends DecodedPicture> {
  /** The next decoded picture in presentation order, or `null` at the end of the run. */
  next(): Promise<S | null>;
  close(): Promise<void>;
}

export interface PictureStream<S extends DecodedPicture, P> {
  /** How far after a time a picture may be stamped and still be the one shown at it, in ticks. */
  readonly slack: bigint;
  /** Decodes from the picture shown at `from` up to `end`, exclusive, or the stream's end. */
  open(from: bigint, end?: bigint): Promise<PictureRun<S>>;
  timeOf(decoded: S): bigint;
  /** Copies the picture out of the decoder and closes `decoded`. */
  copy(decoded: S): Promise<P>;
  bytesOf(picture: P): number;
}

interface TimedPicture<P> {
  readonly time: bigint;
  readonly picture: P;
}

/** Answers a run's requests for a source's pictures while decoding each stretch about once. */
export class PictureCursor<S extends DecodedPicture, P> {
  readonly #stream: PictureStream<S, P>;
  #run: PictureRun<S> | undefined;
  #shown: TimedPicture<P> | undefined;
  #ahead: S | null | undefined;
  #firstOfStream: TimedPicture<P> | undefined;
  #behind: TimedPicture<P>[] = [];
  #behindCompleteBelow = 0n;

  constructor(stream: PictureStream<S, P>) {
    this.#stream = stream;
  }

  async frame(
    from: "start" | "after",
    time: bigint,
    forward: boolean,
  ): Promise<P | null> {
    if (from === "after")
      return forward ? this.#next(time) : this.#lastBefore(time);
    const deadline = time + this.#stream.slack;
    if (
      this.#firstOfStream !== undefined &&
      deadline < this.#firstOfStream.time
    )
      return this.#firstOfStream.picture;
    if (!forward)
      return (await this.#lastBefore(deadline + 1n)) ?? this.#shownBy(deadline);
    this.#behind = [];
    return this.#shownBy(deadline);
  }

  async close(): Promise<void> {
    this.#ahead?.close();
    this.#ahead = undefined;
    this.#shown = undefined;
    this.#behind = [];
    const run = this.#run;
    this.#run = undefined;
    await run?.close();
  }

  async #shownBy(deadline: bigint): Promise<P | null> {
    const shown = this.#shown;
    if (shown === undefined || shown.time > deadline)
      return this.#openAt(deadline);
    const ahead = await this.#peek();
    if (ahead === null || this.#stream.timeOf(ahead) > deadline)
      return shown.picture;
    if (deadline - this.#stream.timeOf(ahead) > READ_ON_TICKS)
      return this.#openAt(deadline);
    return this.#show(await this.#readOn(deadline));
  }

  async #next(after: bigint): Promise<P | null> {
    if (this.#shown?.time !== after) await this.#reopen(after);
    for (;;) {
      const decoded = await this.#peek();
      if (decoded === null) return null;
      this.#ahead = undefined;
      if (this.#stream.timeOf(decoded) > after) return this.#show(decoded);
      decoded.close();
    }
  }

  async #openAt(deadline: bigint): Promise<P | null> {
    await this.#reopen(deadline);
    const decoded = await this.#peek();
    if (decoded === null) return null;
    this.#ahead = undefined;
    const picture = await this.#show(decoded);
    if (this.#shown !== undefined && this.#shown.time > deadline)
      this.#firstOfStream = this.#shown;
    return picture;
  }

  async #reopen(from: bigint): Promise<void> {
    await this.close();
    this.#run = await this.#stream.open(from);
  }

  async #peek(): Promise<S | null> {
    if (this.#ahead === undefined)
      this.#ahead = (await this.#run?.next()) ?? null;
    return this.#ahead;
  }

  async #readOn(deadline: bigint): Promise<S> {
    let reached = await this.#peek();
    if (reached === null) throw new Error("no picture was read ahead");
    this.#ahead = undefined;
    try {
      for (;;) {
        const decoded = await this.#peek();
        if (decoded === null || this.#stream.timeOf(decoded) > deadline)
          return reached;
        this.#ahead = undefined;
        reached.close();
        reached = decoded;
      }
    } catch (error) {
      reached.close();
      throw error;
    }
  }

  async #show(decoded: S): Promise<P> {
    const time = this.#stream.timeOf(decoded);
    this.#shown = undefined;
    const picture = await this.#stream.copy(decoded);
    this.#shown = { time, picture };
    return picture;
  }

  async #lastBefore(bound: bigint): Promise<P | null> {
    if (bound <= (this.#firstOfStream?.time ?? 0n)) return null;
    const first = this.#behind[0];
    if (
      first === undefined ||
      bound > this.#behindCompleteBelow ||
      first.time >= bound
    )
      await this.#fillBehind(bound);
    this.#behind = this.#behind.filter(({ time }) => time < bound);
    this.#behindCompleteBelow = bound;
    return this.#behind.at(-1)?.picture ?? null;
  }

  async #fillBehind(bound: bigint): Promise<void> {
    await this.close();
    for (let back = FIRST_LOOK_BACK_TICKS; ; back *= 2n) {
      const from = bound - back;
      const run = await this.#stream.open(from, bound);
      try {
        this.#behind = await this.#collect(run, from, bound);
      } finally {
        await run.close();
      }
      if (this.#behind.length > 0 || from <= 0n) return;
    }
  }

  async #collect(
    run: PictureRun<S>,
    from: bigint,
    bound: bigint,
  ): Promise<TimedPicture<P>[]> {
    const held: TimedPicture<P>[] = [];
    let bytes = 0;
    for (;;) {
      const decoded = await run.next();
      if (decoded === null) return held;
      const time = this.#stream.timeOf(decoded);
      if (time >= bound) {
        decoded.close();
        return held;
      }
      const picture = await this.#stream.copy(decoded);
      const timed = { time, picture };
      if (bytes === 0 && time > from) this.#firstOfStream = timed;
      bytes += this.#stream.bytesOf(picture);
      held.push(timed);
      while (bytes > BEHIND_BYTES && held.length > 1) {
        const dropped = held.shift();
        if (dropped !== undefined)
          bytes -= this.#stream.bytesOf(dropped.picture);
      }
    }
  }
}
