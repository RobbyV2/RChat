// Older WebViews have AbortController but no AbortSignal.any. Dispose the fallback
// after each operation so a long-lived account or call doesn't retain past requests.
export function combineSignals(...sources: AbortSignal[]) {
  if (typeof AbortSignal.any === 'function')
    return { signal: AbortSignal.any(sources), dispose() {} }

  const controller = new AbortController()
  function dispose() {
    for (const source of sources) source.removeEventListener('abort', cancel)
  }
  function cancel(this: AbortSignal) {
    dispose()
    controller.abort(this.reason)
  }
  const stopped = sources.find(source => source.aborted)
  if (stopped) controller.abort(stopped.reason)
  else {
    for (const source of sources) source.addEventListener('abort', cancel, { once: true })
  }
  return { signal: controller.signal, dispose }
}
