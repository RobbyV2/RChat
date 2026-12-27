import { mobileOs } from './desktop'

interface Nav {
  userAgent?: string
  maxTouchPoints?: number
  userAgentData?: { mobile?: boolean }
}

// A phone or tablet browser (iPadOS reports a Mac with a touch screen).
export const mobileBrowser = (nav: Nav | undefined) => {
  if (!nav) return false
  if (nav.userAgentData?.mobile === true) return true
  const ua = nav.userAgent ?? ''
  return (
    /Android|iPhone|iPad|iPod|Mobile/i.test(ua) ||
    (/Macintosh/.test(ua) && (nav.maxTouchPoints ?? 0) > 1)
  )
}

// Whether the system drops pages that stay in the background, so P2P sessions pause there after
// a while hidden: the mobile shell and mobile browsers, never computers.
export const pausesHidden = (
  nav: Nav | undefined = typeof navigator === 'undefined' ? undefined : navigator,
  w: unknown = typeof window === 'undefined' ? undefined : window
) => mobileOs(w) !== null || mobileBrowser(nav)

interface PageEvents {
  visibilityState: string
  addEventListener(type: string, fn: () => void): void
  removeEventListener?(type: string, fn: () => void): void
}

// Calls `onResume` with how long the page was away when it shows again after `gapMs` or more
// hidden or frozen (a phone puts a hidden app to sleep). Times are read from `now`.
export const resumeAfter = (
  gapMs: number,
  onResume: (awayMs: number) => void,
  now: () => number,
  doc: PageEvents | undefined = typeof document === 'undefined' ? undefined : document
): (() => void) => {
  if (!doc) return () => {}
  let away: number | null = doc.visibilityState === 'visible' ? null : now()
  const hide = () => {
    away ??= now()
  }
  const show = () => {
    if (away === null) return
    const ms = now() - away
    away = null
    if (ms >= gapMs) onResume(ms)
  }
  const visibility = () => (doc.visibilityState === 'visible' ? show() : hide())
  doc.addEventListener('visibilitychange', visibility)
  doc.addEventListener('freeze', hide)
  doc.addEventListener('resume', show)
  return () => {
    // A few embedded shells expose only addEventListener on their document shim. The
    // subscription still works there, and cleanup must remain best-effort rather than
    // turning sign-out into an uncaught error.
    doc.removeEventListener?.('visibilitychange', visibility)
    doc.removeEventListener?.('freeze', hide)
    doc.removeEventListener?.('resume', show)
  }
}
