/**
 * Backend commands run on worker threads, so two calls that are both in flight
 * may finish in either order. Calls made through one queue start only after the
 * previous one has ended, in the order they were made.
 */
export function serialQueue() {
  let tail: Promise<unknown> = Promise.resolve();
  return <T>(call: () => Promise<T>): Promise<T> => {
    const result = tail.then(call, call);
    tail = result.catch(() => {});
    return result;
  };
}
