// Concurrent users share a load. A rejection permits another attempt, and unloading
// detaches even an unfinished load so it cannot replace or clear its successor.
export function moduleLoader<M extends object>(missing: string, onLoad?: () => void) {
  let value: M | null = null
  let pending: Promise<void> | null = null
  const ready = (load: () => Promise<M>) => {
    if (pending) return pending
    const attempt = load().then(
      module => {
        if (pending !== attempt) return
        value = module
        onLoad?.()
      },
      (error: unknown) => {
        if (pending === attempt) pending = null
        throw error
      }
    )
    return (pending = attempt)
  }
  return {
    ready,
    loaded: () => value !== null,
    unload() {
      pending = null
      value = null
    },
    get(): M {
      if (!value) throw new Error(missing)
      return value
    },
  }
}
