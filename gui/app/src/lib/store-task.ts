// (#2701, #2703) The rules of a background read, apart from React: when to ask before reading a
// large store, and that an answer to an abandoned question is never delivered.

/** The store work behind one view. A new function means a new question. */
export type StoreTask<T> = (signal: AbortSignal) => Promise<T>;

export type TaskResult<T> = { data: T; error: null } | { data: null; error: string };

/** Starts `task` and hands its result to `settle`, unless the returned function was called first. */
export function startTask<T>(
  task: StoreTask<T>,
  settle: (result: TaskResult<T>) => void,
): () => void {
  const controller = new AbortController();
  const deliver = (result: TaskResult<T>) => {
    if (!controller.signal.aborted) settle(result);
  };
  const run = async () => task(controller.signal);
  run().then(
    (data) => deliver({ data, error: null }),
    (cause: unknown) =>
      deliver({ data: null, error: cause instanceof Error ? cause.message : String(cause) }),
  );
  return () => controller.abort();
}

/**
 * Above this many quads a tool asks before it reads the store. Each query runs on the tab's
 * main thread and cannot be interrupted, so a very large store can pause the interface.
 */
export const AUTO_READ_MAX_QUADS = 250_000;

/**
 * Whether to ask before reading a store of `size` quads. Agreeing covers that store and its
 * growth to twice the size agreed to, not a much larger one loaded later.
 */
export function mustAskToRead(size: number, agreedSize: number | null): boolean {
  return size > AUTO_READ_MAX_QUADS && (agreedSize === null || size > agreedSize * 2);
}
