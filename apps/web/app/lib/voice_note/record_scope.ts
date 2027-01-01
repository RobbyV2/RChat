import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import { inShell, listen } from '../platform/desktop'
import { viewKey } from '../view'

// The permission prompt, microphone and preview all belong to the destination
// that opened them. Observe changes even if the composer stays mounted.
export function recordingScope(
  account: AccountSession,
  page: EventTarget & { readonly hidden: boolean } = globalThis.document
) {
  const controller = new AbortController()
  const { signal } = controller
  const abort = () => controller.abort()
  const session = account.lifetime.sessionMark()
  const version = client.shownVersion()
  const origin = account.conn.origin
  const { me, guest, signedOut, authExpired, view } = account.store.getState()
  const here = view && viewKey(view)
  const valid = () => {
    const next = account.store.getState()
    return (
      !signal.aborted &&
      !session.aborted &&
      next.me?.username === me?.username &&
      next.guest === guest &&
      next.signedOut === signedOut &&
      next.authExpired === authExpired &&
      account.conn.origin === origin &&
      client.shownVersion() === version &&
      (next.view && viewKey(next.view)) === here
    )
  }
  const changed = () => {
    if (!valid()) abort()
  }
  const off = account.store.subscribe(changed)
  const leave = client.subscribe(changed)
  signal.addEventListener(
    'abort',
    () => {
      off()
      leave()
    },
    { once: true }
  )
  session.addEventListener('abort', abort, { signal })
  const hidden = () => {
    if (page.hidden) abort()
  }
  page?.addEventListener('visibilitychange', hidden, { signal })
  const finishCapture = () => page?.removeEventListener('visibilitychange', hidden)
  // Closing the desktop window can merely hide it in the system tray.
  if (inShell())
    void listen('window-hiding', abort).then(
      off => (signal.aborted ? off() : signal.addEventListener('abort', off, { once: true })),
      () => {}
    )
  return { signal, abort, valid, finishCapture }
}
