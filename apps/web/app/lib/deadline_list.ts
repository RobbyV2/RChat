import type { Time, Cancel } from './clock'

// Until the next wake-up. null means there is no future deadline.
export const expiryDelay = (expiresAt: number | null, nowMs: number) => {
  if (expiresAt === null) return null
  const wait = expiresAt * 1000 - nowMs
  return wait > 0 ? Math.min(wait, 2 ** 31 - 1) : null
}

// Absolute seconds at the API boundary. A 30-day timer needs more than one
// timeout. A clock change can also wake us before the wall clock has caught up.
export function onDeadline(clock: Time, at: number | null, expire: () => void): Cancel {
  let stop: Cancel | undefined
  const arm = () => {
    if (at === null) return
    const delay = expiryDelay(at, clock.now()) ?? 0
    stop = clock.after(delay, () => {
      if (clock.now() < at * 1000) arm()
      else expire()
    })
  }
  arm()
  return () => stop?.()
}

// One wake-up for the nearest deadline in a page. Each refresh replaces the
// previous wake-up. Long timers exceed the browser's maximum timeout.
export function deadlineList(clock: Time, refresh: () => void) {
  let cancel: Cancel | undefined
  const clear = () => {
    cancel?.()
    cancel = undefined
  }
  // Replace the whole schedule in one pass, even when multiple panels show a post.
  function scan<T>(visit: (keep: (expires?: number | null) => boolean) => T): T {
    clear()
    const now = clock.now()
    let next = Infinity
    const result = visit(expires => {
      if (expires == null) return true
      const at = expires * 1000
      if (!Number.isFinite(at) || at <= now) return false
      next = Math.min(next, at)
      return true
    })
    if (next < Infinity) cancel = onDeadline(clock, next / 1000, refresh)
    return result
  }
  function live<T extends { expires_at?: number | null }>(rows: T[]): T[] {
    const kept = scan(keep => rows.filter(m => keep(m.expires_at)))
    return kept.length === rows.length ? rows : kept
  }
  return { live, scan, clear }
}
