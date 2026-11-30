import { client } from './client/client'
import type { AccountSession } from './client/session'
import { sharing } from './platform'

// Only the outcome goes into the toast. Clipboard text can contain a private link or a password.
export async function copyText(text: string, success = 'Copied', owner?: AccountSession) {
  const report = (ok: boolean) => {
    if (ok) client.toasts.ok(success)
    else client.toasts.fail("Couldn't copy. Your browser blocked it.")
  }
  const done = owner ? owner.lifetime.inSession(report) : report
  const ok = await sharing(owner)
    .copyText(text)
    .catch(() => false)
  done(ok)
  return ok
}
