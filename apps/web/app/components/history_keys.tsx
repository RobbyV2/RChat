'use client'

import { useEffect } from 'react'
import { client } from '../lib/client/client'
import type { AccountSession } from '../lib/client/session'
import type { P2pApp } from '../lib/p2p/app/runtime'
import { openPeerPlace } from '../lib/p2p/place_link'
import { viewKey, type View } from '../lib/view'
import { visitList } from '../lib/visits'
import { useKeyActions } from './app_keys'
import { closePanels } from './ui'

// A place the reader viewed: an instance view (a channel, a DM, home) or a P2P server channel or
// conversation, of an account.
type Visit =
  | { account: AccountSession; kind: 'hosted'; view: View | null }
  | { account: AccountSession; kind: 'p2p'; app: P2pApp; room: string; ch: string | null }

const same = (a: Visit, b: Visit) => {
  if (a.account !== b.account) return false
  switch (a.kind) {
    case 'hosted':
      return (
        b.kind === 'hosted' &&
        (a.view ? viewKey(a.view) : null) === (b.view ? viewKey(b.view) : null)
      )
    case 'p2p':
      return b.kind === 'p2p' && a.app === b.app && a.room === b.room && a.ch === b.ch
  }
}

const visits = visitList(same)

// What the page shows now, or null while it shows the P2P home with nothing open or a P2P
// server that has not opened a channel yet.
const visitNow = (): Visit | null => {
  const account = client.shown()
  const app = account.identities.coversView() ? account.identities.viewed() : null
  if (!app) return { account, kind: 'hosted', view: account.store.getState().view }
  const s = app.useP2p.getState()
  const room = s.chat?.room ?? s.server?.room ?? null
  // A server on its way to a channel is not a place yet.
  if (room === null || (s.server !== null && s.server.ch === null)) return null
  return { account, kind: 'p2p', app, room, ch: s.server?.ch ?? s.chat?.ch ?? null }
}

const reopen = (visit: Visit) => {
  if (client.shown() !== visit.account) {
    if (!client.live().includes(visit.account) || !client.show(visit.account)) return
  }
  closePanels()
  const { account } = visit
  switch (visit.kind) {
    case 'hosted': {
      account.identities.viewed()?.p2p.closeHome()
      const s = account.store.getState()
      if (!visit.view) s.goHome()
      else if (visit.view.kind === 'channel')
        void s.openChannel(visit.view.server, visit.view.channelId, 'push')
      else void s.openDm(visit.view.dmId, 'push')
      return
    }
    case 'p2p':
      account.identities.show(visit.app)
      void openPeerPlace(visit.app, { kind: 'peer', room: visit.room, ch: visit.ch, event: null })
  }
}

// Follows the places the page shows, the account's own and its P2P identities', for the whole
// page: the screens that hold the keys come and go with the account they show.
let following = false
const follow = () => {
  if (following) return
  following = true
  let off: (() => void)[] = []
  const note = () => {
    const now = visitNow()
    if (now) visits.note(now)
  }
  // The registry of identities runs its listeners from its own set: a new subscription waits
  // for that to end.
  let queued = false
  const rewatch = () => {
    if (queued) return
    queued = true
    queueMicrotask(() => {
      queued = false
      watch()
    })
  }
  const watch = () => {
    for (const stop of off) stop()
    const account = client.shown()
    off = [
      account.store.subscribe((s, p) => {
        if (s.view !== p.view) note()
      }),
      account.identities.subscribe(rewatch),
      ...account.identities.list().map(app =>
        app.useP2p.subscribe((s, p) => {
          if (s.server !== p.server || s.chat?.room !== p.chat?.room || s.home !== p.home) note()
        })
      ),
    ]
    note()
  }
  let shown = client.shown()
  client.subscribe(() => {
    if (client.shown() === shown) return
    shown = client.shown()
    rewatch()
  })
  watch()
}

// The keys that go back and forward through the places viewed, instance and P2P alike.
export function useHistoryKeys() {
  useEffect(follow, [])
  useKeyActions({
    historyBack: () => {
      const visit = visits.back()
      if (visit) reopen(visit)
    },
    historyForward: () => {
      const visit = visits.forward()
      if (visit) reopen(visit)
    },
  })
}
