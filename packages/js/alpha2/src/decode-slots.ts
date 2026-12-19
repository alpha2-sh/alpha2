export class DecodeSlots {
  readonly #capacity: number;
  #held = 0;
  #closed = false;
  readonly #waiters: Array<() => void> = [];

  constructor(capacity: number) {
    this.#capacity = capacity;
  }

  get held(): number {
    return this.#held;
  }

  async acquire(): Promise<void> {
    if (this.#closed || this.#held < this.#capacity) {
      this.#held += 1;
      return;
    }
    await new Promise<void>((resolve) => this.#waiters.push(resolve));
  }

  release(): void {
    const next = this.#waiters.shift();
    if (next === undefined) this.#held -= 1;
    else next();
  }

  close(): void {
    this.#closed = true;
    const waiters = this.#waiters.splice(0);
    this.#held += waiters.length;
    for (const wake of waiters) wake();
  }
}
