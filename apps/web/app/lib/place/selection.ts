import { chatKey, threadKey as peerThreadKey } from '../p2p/app'
import { identityScopeKey } from '../p2p/app/host'
import { chatScope, threadScope } from '../p2p/app/store'
import type { P2pMessage } from '../p2p/dm'
import { PURGE_IDS, purgeChunks, type PurgeReq } from '../p2p/purge'
import { time } from '../platform/time'
import type { PickKey } from '../selection'
import { addPickingResolver, type PickRule, type Picking } from '../selection_source'
import type { AccountSession } from '../client/session'
import { constant } from './live'
import { EXCEPT_MAX, pickingFor } from '../selection_store'
import { threadKey } from '../store'
import type { Message } from '../types'
import { viewKey } from '../view'
import type { ComposerList } from './composer'
import { defineFeature, featureAt, isUnsupported } from './feature'
import { built } from './live'
import { P2pDm, P2pRoom, type HostedDm, type HostedServer } from './place'
import { channelCanIn } from './rights'
import { accountRows, rows } from './rows'
import { shownOf } from './shown'

// The message selection of a place: one source per list (the conversation, and the thread open
// beside it), which the selection bar and its actions read whichever place the list is in.
export interface PickingOf {
  at: (list: ComposerList) => Picking
}

const perList = (make: (list: ComposerList) => Picking): PickingOf => {
  const made = new Map<ComposerList, Picking>()
  return {
    at: list => {
      let known = made.get(list)
      if (!known) {
        known = make(list)
        made.set(list, known)
      }
      return known
    },
  }
}

const NO_ROWS: Message[] = []

// A hosted list goes by the key of the view (or of the open thread): its source is the
// instance's own for that key.
const hosted = (place: HostedServer | HostedDm): PickingOf =>
  perList(list => {
    const { account } = place
    const scope = () => {
      const s = account.store.getState()
      if (list === 'thread') return s.panel?.kind === 'thread' ? threadKey(s.panel.root.id) : null
      return s.view ? viewKey(s.view) : null
    }
    const now = () => {
      const k = scope()
      return k === null ? null : pickingFor(account, k)
    }
    const rowsNow = () => now()?.rows.get() ?? NO_ROWS
    return {
      scope,
      rows: { get: rowsNow, subscribe: changed => account.store.subscribe(changed) },
      key: m => now()?.key(m) ?? null,
      me: () => account.store.getState().me?.username ?? null,
      moderates: () => now()?.moderates() ?? false,
      canDelete: m => now()?.canDelete(m) ?? false,
      dm: () => place.kind === 'hostedDm',
      where: () => now()?.where() ?? 'here',
      handles: true,
      exceptMax: EXCEPT_MAX,
      can: { pin: true, links: true, forward: true, pages: true },
      count: rule => now()?.count(rule) ?? Promise.reject(new Error('Nothing is open')),
      remove: keys => now()?.remove(keys) ?? Promise.resolve(0),
      removeAll: (rule, counted) => now()?.removeAll(rule, counted) ?? Promise.resolve(null),
    }
  })

// What of a stored P2P message a purge can delete: a message or a poll, not a line the app
// made, a call, a copy from a followed channel or a row of an old copy.
const pickable = (p: P2pMessage) =>
  !p.system && !p.call && !p.follow && !p.removed && !p.slowHidden && !p.archived

const plural = (n: number) => `${n.toLocaleString('en-US')} ${n === 1 ? 'message' : 'messages'}`

const peer = (place: P2pRoom | P2pDm): PickingOf =>
  perList(list => {
    const { app, room, account } = place
    const { useP2p, p2pDm } = app
    const inThread = list === 'thread'
    const here =
      place.kind === 'p2pRoom' ? P2pRoom.open(app, room, list) : P2pDm.open(app, room, list)
    const shown = shownOf(here)
    const listed = featureAt(rows, place)
    const flags = (isUnsupported(listed) ? accountRows(account) : listed).at(list)
    // The list as it is open now: the key its drafts go by, its selection key, and its channel.
    const open = () => {
      const s = useP2p.getState()
      if (inThread) {
        const t = s.thread !== null && s.thread.room === room ? s.thread : null
        return t === null
          ? null
          : {
              draft: peerThreadKey(t),
              scope: identityScopeKey(app.localId, threadScope(t)),
              ch: t.ch,
              root: t.root as string | null,
            }
      }
      const c = s.chat !== null && s.chat.room === room ? s.chat : null
      return c === null
        ? null
        : {
            draft: chatKey(c),
            scope: identityScopeKey(app.localId, chatScope(c.room, c.ch)),
            ch: c.ch ?? null,
            root: null,
          }
    }
    const picks = built(
      () => [shown.get(), open()?.root ?? null] as const,
      ([now, root]) => now.rows.filter(r => pickable(r.p) && r.p.id !== root).map(r => r.m)
    )
    const stored = (m: Message) => {
      const p = shown.get().stored(m)
      return p && pickable(p) && p.id !== open()?.root ? p : null
    }
    const me = () => useP2p.getState().me
    const moderates = () => {
      const at = open()
      return place.kind === 'p2pRoom' && !!at?.ch && channelCanIn(place, at.ch).get().manage
    }
    const asked = (rule: PickRule, to: number): PurgeReq => {
      // In a conversation a purge only ever deletes its sender's messages.
      const by = rule.author ?? (place.kind === 'p2pDm' ? me() : null)
      return {
        range: { to, ...(by ? { by } : {}) },
        except: ((rule.except ?? []) as string[]).slice(0, PURGE_IDS),
      }
    }
    return {
      scope: () =>
        account.mode === 'shown' &&
        account.identities.viewed() === app &&
        account.identities.coversView() &&
        (!inThread || useP2p.getState().panel === 'thread')
          ? (open()?.scope ?? null)
          : null,
      rows: { get: picks, subscribe: changed => useP2p.subscribe(changed) },
      key: m => stored(m)?.id ?? null,
      me,
      moderates,
      canDelete: m => {
        const now = flags.get()
        return (
          stored(m) !== null &&
          now.of(m, { timedOut: now.until !== null && now.until > time().now(), root: false })
            .canDelete
        )
      },
      dm: () => place.kind === 'p2pDm',
      where: () => {
        if (inThread) return 'in this thread'
        if (place.kind === 'p2pDm') return 'in this conversation'
        const ch = open()?.ch
        const name = useP2p.getState().servers[room]?.channels.find(c => c.id === ch)?.name
        return name ? `in #${name}` : 'in this channel'
      },
      handles: false,
      exceptMax: PURGE_IDS,
      can: { pin: false, links: false, forward: false, pages: false },
      count: async rule => {
        const at = open()
        const upto = account.time.now()
        const r = at ? await p2pDm.purgeCount(at.draft, asked(rule, upto)) : null
        return { total: r?.held ?? 0, deletable: r?.held ?? 0, atLeast: true, upto }
      },
      remove: async (keys: PickKey[]) => {
        const at = open()
        if (!at) return 0
        let n = 0
        for (const req of purgeChunks(keys as string[])) {
          await p2pDm.purge(at.draft, req)
          n += req.ids?.length ?? 0
        }
        return n
      },
      removeAll: async (rule, counted) => {
        const at = open()
        if (!at || counted.upto == null) return null
        await p2pDm.purge(at.draft, asked(rule, counted.upto))
        return `Deleted at least ${plural(counted.deletable)}`
      },
    }
  })

export const picking = defineFeature<PickingOf>('picking', {
  hostedServer: hosted,
  p2pRoom: peer,
  hostedDm: hosted,
  p2pDm: peer,
})

// A P2P list that is not open: nothing to pick, nothing to delete.
const CLOSED: Picking = {
  scope: () => null,
  rows: constant(NO_ROWS),
  key: () => null,
  me: () => null,
  moderates: () => false,
  canDelete: () => false,
  dm: () => false,
  where: () => 'here',
  handles: false,
  exceptMax: 0,
  can: { pin: false, links: false, forward: false, pages: false },
  count: () => Promise.resolve({ total: 0, deletable: 0, atLeast: true }),
  remove: () => Promise.resolve(0),
  removeAll: () => Promise.resolve(null),
}

const at = (place: P2pRoom | P2pDm, list: ComposerList) => {
  const here = featureAt(picking, place)
  return isUnsupported(here) ? CLOSED : here.at(list)
}

// The selection key of a P2P list names the conversation or thread an identity of the account
// has open.
addPickingResolver((owner, scope) => {
  if (!scope.includes('p2p:')) return null
  for (const app of (owner as AccountSession).identities.list()) {
    const { chat, thread } = app.useP2p.getState()
    if (chat && identityScopeKey(app.localId, chatScope(chat.room, chat.ch)) === scope)
      return at(chat.ch ? P2pRoom.open(app, chat.room) : P2pDm.open(app, chat.room), 'main')
    if (thread && identityScopeKey(app.localId, threadScope(thread)) === scope)
      return at(thread.ch ? P2pRoom.open(app, thread.room) : P2pDm.open(app, thread.room), 'thread')
  }
  return CLOSED
})
