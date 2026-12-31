/**
 * Runs a long job in pieces so the page stays responsive. Unless `defer` is
 * set, the first slice runs at once, so a small job is finished when this
 * returns. Each `yield` of `steps` is a point where the job may pause. Returns
 * the cancel function.
 */
export function runInSlices(steps: Iterator<unknown>, sliceMs = 30, defer = false): () => void {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const slice = () => {
    const started = performance.now();
    do {
      if (steps.next().done) return;
    } while (performance.now() - started < sliceMs);
    timer = setTimeout(slice, 0);
  };
  if (defer) timer = setTimeout(slice, 0);
  else slice();
  return () => clearTimeout(timer);
}
