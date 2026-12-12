import type { AccountSession } from '../client/session'
import type { Selection } from '../selection'
import { READABLE_EXPORT_ENABLED } from './availability'

type Open = (selection: Selection) => void
const requests = new WeakMap<AccountSession, Map<string, Open>>()

export function bindArchive(account: AccountSession, scope: string, open: Open) {
  const map = requests.get(account) ?? new Map<string, Open>()
  requests.set(account, map)
  map.set(scope, open)
  return () => {
    if (map.get(scope) === open) map.delete(scope)
  }
}

export function askArchive(account: AccountSession, selection: Selection | null) {
  if (READABLE_EXPORT_ENABLED && selection && account.store.getState().selection === selection)
    requests.get(account)?.get(selection.scope)?.(selection)
}
