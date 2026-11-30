import { useCallback, useEffect, useSyncExternalStore } from 'react'
import { useAccount } from './client/react'
import type { AccountSession } from './client/session'
import { paneKey, paneSetting, withPaneWidth, type Pane, type PaneWidths } from './pane_widths'
import { useStore } from './store'

// What each account's panes are drawn at now: the stored widths, or a drag's width until it
// ends. Kept by storage key, so every view of one account agrees.
const shown = new WeakMap<AccountSession, Map<string, PaneWidths>>()
const listeners = new Set<() => void>()
const changed = () => {
  for (const listener of listeners) listener()
}
const subscribe = (listener: () => void) => {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

const EMPTY: PaneWidths = {}

const widthsOf = (acct: AccountSession, owner: string | null) => {
  let byKey = shown.get(acct)
  if (!byKey) shown.set(acct, (byKey = new Map()))
  const key = paneKey(owner)
  let widths = byKey.get(key)
  if (!widths) byKey.set(key, (widths = paneSetting.read(acct.conn, owner)))
  return { byKey, key, widths }
}

// The pane widths of the account around it, and a setter: `final` false only draws a width (a
// drag in progress), true also keeps it. A guest's are kept as the guest's; signed out, nothing
// is kept.
export function usePaneWidths() {
  const acct = useAccount()
  const owner = useStore(s => (s.me ? s.me.username : s.guest ? null : undefined))
  const widths = useSyncExternalStore(
    subscribe,
    () => (owner === undefined ? EMPTY : widthsOf(acct, owner).widths),
    () => EMPTY
  )
  useEffect(() => {
    if (owner === undefined) return
    const key = paneKey(owner)
    const onStorage = (e: StorageEvent) => {
      if (e.key !== paneSetting.key(acct.conn, owner)) return
      shown.get(acct)?.set(key, paneSetting.read(acct.conn, owner))
      changed()
    }
    window.addEventListener('storage', onStorage)
    return () => window.removeEventListener('storage', onStorage)
  }, [acct, owner])
  const setWidth = useCallback(
    (pane: Pane, width: number, final: boolean) => {
      if (owner === undefined) return
      const { byKey, key, widths: now } = widthsOf(acct, owner)
      const next = withPaneWidth(now, pane, width)
      byKey.set(key, next)
      if (final) paneSetting.write(acct.conn, next, owner)
      changed()
    },
    [acct, owner]
  )
  return { widths, setWidth }
}
