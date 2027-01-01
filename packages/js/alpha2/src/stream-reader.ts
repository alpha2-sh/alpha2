export interface StreamReader<T> {
  read(): Promise<T | undefined>;
  close(): void;
}

export function streamReader<T>(
  stream: ReadableStream<T>,
  signal: AbortSignal | undefined,
): StreamReader<T> {
  const reader = stream.getReader();
  let ended = false;
  const cancel = () => void reader.cancel(signal?.reason).catch(() => {});
  signal?.addEventListener("abort", cancel, { once: true });
  return {
    async read() {
      signal?.throwIfAborted();
      const { done, value } = await reader.read();
      signal?.throwIfAborted();
      ended = done;
      return value;
    },
    close() {
      signal?.removeEventListener("abort", cancel);
      if (!ended) cancel();
      reader.releaseLock();
    },
  };
}
