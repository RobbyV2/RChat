import { CommandLog } from '../command_log/session'
import { notifications } from '../platform'
import { forgetReminders } from '../reminders'
import type { Book } from './book'
import { KeyScope } from './keys'

// Reordering a book or a peer within one account changes no ownership. A failed local
// operation cannot block a sign-out or undo an already committed book update.
export function updateRecordOwners(before: Book, after: Book) {
  const accounts = new Set<string>()
  const peers = new Map<string, { scope: string; local: string }>()
  for (const { origin, accounts: entries } of after.instances)
    for (const { username, identities } of entries) {
      const scope = KeyScope.exact(origin, username)
      accounts.add(scope)
      for (const peer of identities) if (peer.ik) peers.set(peer.ik, { scope, local: peer.local })
    }
  for (const { origin, accounts: entries } of before.instances)
    for (const { username, identities } of entries) {
      const scope = KeyScope.exact(origin, username)
      if (!accounts.has(scope)) {
        void CommandLog.removeAccount(origin, username).catch(() => {})
        void forgetReminders(scope, notifications().reminder).catch(() => {})
        continue
      }
      for (const { ik } of identities) {
        const to = ik && peers.get(ik)
        if (ik && to && to.scope !== scope)
          void CommandLog.moveAttached(scope, to.scope, to.local, ik)?.catch(() => {})
      }
    }
}
