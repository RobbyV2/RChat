'use client'

import { useEffect } from 'react'
import { client } from '../lib/client/client'
import type { AccountSession } from '../lib/client/session'
import { switchActor, switcherSession } from '../lib/client/switch_actor'
import { liveSwitcherRows, type SwitcherRow } from '../lib/client/switcher_rows'
import { DEFAULT_VIEW, type InboxAdapter, type InboxEntry } from '../lib/inbox'
import { ACCOUNT_SLOTS, type AppAction } from '../lib/keybinds'
import { useKeyActions } from './app_keys'
import { closePanels } from './ui'

// The accounts of the switcher in its order (its P2P identities left out).
const accountRows = (): SwitcherRow[] =>
  liveSwitcherRows()
    .groups.flatMap(g => g.rows)
    .filter(r => r.local === null && r.username !== null)

const rowOf = (account: AccountSession) => {
  const s = account.store.getState()
  const username = s.me?.username ?? account.credentialTarget
  return accountRows().find(r => r.origin === account.conn.origin && r.username === username)
}

const switchTo = (row: SwitcherRow | undefined) => {
  if (!row || row.active) return
  closePanels()
  void switchActor(row, client.shown())
}

// The newest unread ping of `account`, from each of its inbox sources.
const newestPing = async (
  account: AccountSession
): Promise<{ entry: InboxEntry; adapter: InboxAdapter } | null> => {
  const firsts = await Promise.all(
    account.inbox.inboxAdapters().map(adapter =>
      adapter.load({ ...DEFAULT_VIEW, unread: true }, null).then(
        page => (page.entries[0] ? { entry: page.entries[0], adapter } : null),
        () => null
      )
    )
  )
  return firsts.reduce<{ entry: InboxEntry; adapter: InboxAdapter } | null>(
    (best, next) =>
      next && (!best || next.entry.created_at > best.entry.created_at) ? next : best,
    null
  )
}

// The account shown before the one shown now, followed for the whole page: the screens that
// hold the keys come and go with the account they show.
let lastShown: AccountSession | null = null
let watching = false
const watchShown = () => {
  if (watching) return
  watching = true
  let shown = client.shown()
  client.subscribe(() => {
    const now = client.shown()
    if (now === shown) return
    lastShown = shown
    shown = now
  })
}

// The keys that switch accounts: by their place in the switcher, to the next or previous one,
// back to the last one, and to the newest ping on another account.
export function useAccountKeys() {
  useEffect(watchShown, [])
  const step = (dir: -1 | 1) => () => {
    const rows = accountRows()
    const at = rows.findIndex(r => r.active)
    if (rows.length < 2) return
    switchTo(rows[(at + dir + rows.length) % rows.length])
  }
  const runs: Partial<Record<AppAction, () => void>> = {
    accountNext: step(1),
    accountPrev: step(-1),
    accountLast: () => {
      if (lastShown && client.live().includes(lastShown)) switchTo(rowOf(lastShown))
    },
    accountPing: () => {
      const shown = client.shown()
      const others = client.live().filter(a => a !== shown && a.store.getState().me !== null)
      void Promise.all(others.map(a => newestPing(a).then(p => (p ? { ...p, account: a } : null))))
        .then(found =>
          found.reduce<(typeof found)[number]>(
            (best, next) =>
              next && (!best || next.entry.created_at > best.entry.created_at) ? next : best,
            null
          )
        )
        .then(async best => {
          if (!best) return
          const row = rowOf(best.account)
          if (!row) return
          closePanels()
          await switchActor(row, client.shown())
          if (switcherSession(row) === best.account && client.shown() === best.account)
            await best.adapter.open(best.entry)
        })
    },
  }
  ACCOUNT_SLOTS.forEach((slot, i) => {
    runs[slot] = () => switchTo(accountRows()[i])
  })
  useKeyActions(runs)
}
