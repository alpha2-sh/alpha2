const failures = new WeakSet();

/**
 * `reading`, whose rejection {@link isReadFailure} then knows.
 * @template T
 * @param {Promise<T>} reading
 * @returns {Promise<T>}
 */
export async function markReadFailure(reading) {
  try {
    return await reading;
  } catch (error) {
    if (typeof error === "object" && error !== null) failures.add(error);
    throw error;
  }
}

/**
 * Whether `error` says that a file's bytes could not be read, or their read was given up, and
 * nothing about what they hold. A browser rejects the reads of a `Blob` with a `DOMException`.
 * @param {unknown} error
 */
export function isReadFailure(error) {
  return (
    error instanceof DOMException ||
    (typeof error === "object" && error !== null && failures.has(error))
  );
}

/**
 * What `stated` resolves to; null when the file does not state it. Rejects when it could not be
 * read.
 * @template T
 * @param {Promise<T>} stated
 * @returns {Promise<T | null>}
 */
export async function orUnstated(stated) {
  try {
    return await stated;
  } catch (error) {
    if (isReadFailure(error)) throw error;
    return null;
  }
}
