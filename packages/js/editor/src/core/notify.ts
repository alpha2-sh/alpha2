export function callListener<T extends readonly unknown[]>(
  listener: (...values: T) => void,
  ...values: T
): void {
  try {
    listener(...values);
  } catch (error) {
    queueMicrotask(() => {
      throw error;
    });
  }
}

interface Subscription<T extends readonly unknown[]> {
  readonly listener: (...values: T) => void;
}

export class Listeners<T extends readonly unknown[] = []> {
  readonly #subscriptions = new Set<Subscription<T>>();

  get size(): number {
    return this.#subscriptions.size;
  }

  add(listener: (...values: T) => void): () => void {
    const subscription = { listener };
    this.#subscriptions.add(subscription);
    return () => {
      this.#subscriptions.delete(subscription);
    };
  }

  notify(...values: T): void {
    for (const subscription of [...this.#subscriptions])
      if (this.#subscriptions.has(subscription))
        callListener(subscription.listener, ...values);
  }

  clear(): void {
    this.#subscriptions.clear();
  }
}
