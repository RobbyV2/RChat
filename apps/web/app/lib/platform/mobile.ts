import type { Invoke } from './desktop'
import { desktopSharing } from './desktop_sharing'
import type { ShareData, ShareResult, Sharing } from './sharing'

// One text for the share sheet: the message, then the link on its own line.
export const shareText = ({ text, url }: ShareData) =>
  [text, url].filter((part): part is string => !!part).join('\n')

// The mobile shell has the same clipboard and file commands as the desktop one, plus the system
// share sheet. The shell answers false when the user closed the sheet without sharing.
export const mobileSharing = (call: Invoke, report: (message: string) => void): Sharing => ({
  ...desktopSharing(call, report),
  // Mobile document providers write directly. Offer only a completed file to them.
  saveStream: undefined,
  canShare: () => true,
  canPrint: () => false,
  print: async () => false,
  share: async (data): Promise<ShareResult> => {
    const text = shareText(data)
    if (!text) return 'failed'
    try {
      const shared = await call<boolean>('share_text', { title: data.title ?? null, text })
      return shared === false ? 'cancelled' : 'shared'
    } catch {
      return 'failed'
    }
  },
})

export interface BackEnv {
  // What is open on top of the chat; empty when nothing is.
  open: () => string
  // A layer may consume Escape without closing (for example, a submenu).
  escape: () => boolean | void
  // Waits until the page has reacted to `escape`.
  settle: () => Promise<void>
  canGoBack: boolean
  back: () => void
  exit: () => void
}

// The Android back button closes the topmost sheet, menu or dialog first, then goes back through
// the chat's history, and leaves the app at the start of it. When nothing took Escape or closed,
// it goes on to the history step, so a layer that ignores Escape can't trap the button.
export const onBack = async (env: BackEnv) => {
  const before = env.open()
  if (before) {
    if (env.escape()) return
    await env.settle()
    if (env.open() !== before) return
  }
  if (env.canGoBack) env.back()
  else env.exit()
}

// Layers listen for Escape on the window, so the key goes there: sent to the focused field, it
// would also cancel a reply or edit in progress.
export const pressEscape = (target: EventTarget) => {
  const event = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })
  target.dispatchEvent(event)
  return event.defaultPrevented
}
