import { openActionMenu } from '../actions/menu'
import { peerContact } from '../actions/p2p_contact'
import { client } from '../client/client'
import { badgeOf, mutedOf, type NotifyScope } from '../notify'
import { p2pName, personName, type NameValue } from '../names'
import { displayName, shieldOf, type Contact, type Shield } from '../p2p/contacts'
import { dmRoomId } from '../p2p/dm'
import type { Presence } from '../p2p/node'
import { asAccount, type Person } from '../people'
import { scopeMuted, scopePingCount, scopeUnread, unreadMentions } from '../selectors'
import { listedMentions, listedStore } from '../p2p/inbox_source'
import { rowTypers } from '../typing_rows'
import type { DmSummary } from '../types'
import { defineFeature, unsupported } from './feature'
import { built, type Live } from './live'
import type { HostedDm, P2pDm } from './place'

// A contact of the identity, as a conversation row shows them.
export interface ContactFacts {
  ik: string
  presence: Presence
  state: Contact['state']
  shield: Shield
  // What happened to their identity ("moved to a new device"), where something did.
  notice: string | null
}

// One conversation as a list shows it.
export interface ConversationState {
  ready: boolean
  face: { kind: 'account'; user: Person } | { kind: 'key'; ik: string }
  name: NameValue
  withUsername: boolean
  scope: NotifyScope | null
  muted: boolean
  unread: boolean
  mentioned?: boolean
  pings: number
  // Who is typing there, by name.
  typers: readonly string[]
  // The reader's own notes to self.
  self: boolean
  contact: ContactFacts | null
}

export interface Conversation {
  state: Live<ConversationState>
  // Opens the conversation (or, for a contact who isn't mutual, their card). `where`: beside the
  // instance's DM list, or in the P2P home.
  open: (where: 'dms' | 'home') => void
  menu: (x: number, y: number, where?: 'home' | 'sidebar') => void
}

const NONE: readonly string[] = []

const missing = (scope: NotifyScope): ConversationState => ({
  ready: false,
  face: { kind: 'key', ik: '' },
  name: p2pName(''),
  withUsername: false,
  scope,
  muted: false,
  unread: false,
  pings: 0,
  typers: NONE,
  self: false,
  contact: null,
})

// Index only as far as the rows need. A peer room also depends on our identity.
function lookup<T, K>(key: (item: T, me: string) => K) {
  const lists = new WeakMap<T[], { me: string; rows: Map<K, T>; next: number }>()
  return (list: T[], id: K, me = '') => {
    let index = lists.get(list)
    if (index?.me !== me) {
      index = { me, rows: new Map(), next: 0 }
      lists.set(list, index)
    }
    while (!index.rows.has(id) && index.next < list.length) {
      const item = list[index.next]
      const k = key(item, me)
      if (!index.rows.has(k)) index.rows.set(k, item)
      index.next++
    }
    return index.rows.get(id)
  }
}

const byId = lookup((dm: DmSummary) => dm.id)
const byRoom = lookup((c: Contact, me) => dmRoomId(me, c.ik))

const keep = () => {
  let held: readonly string[] = NONE
  return (next: readonly string[]) => {
    if (held.length !== next.length || held.some((x, i) => x !== next[i]))
      held = next.length ? next : NONE
    return held
  }
}

const hosted = ({ account, dmId }: HostedDm): Conversation => {
  const { store } = account
  const scope: NotifyScope = { kind: 'dm', id: dmId }
  const key = `d${dmId}`
  const typing = keep()
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          byId(s.dms, dmId),
          s.reads[key],
          s.notifyPrefs,
          scopePingCount(s, key),
          unreadMentions(s).scopes.has(key),
          s.typing[key],
          s.typingOn,
          s.blocked,
        ] as const
      },
      ([dm, , , pings, mentioned]): ConversationState => {
        const s = initial ? store.getInitialState() : store.getState()
        if (!dm) return missing(scope)
        const user = asAccount(dm.other, 'dm')
        return {
          ready: true,
          face: { kind: 'account', user },
          name: personName(user, dm.is_self),
          withUsername: true,
          scope,
          muted: scopeMuted(s, scope),
          unread: scopeUnread(s, key),
          pings,
          mentioned,
          typers: typing(rowTypers(s, [key], null).names),
          self: dm.is_self,
          contact: null,
        }
      }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    open: () => {
      const switching = client.shown() !== account
      if (switching && !client.show(account)) return
      account.identities.viewed()?.p2p.closeHome()
      void store.getState().openDm(dmId, switching ? 'replace' : 'push')
    },
    menu: (x, y, where = 'sidebar') => {
      const dm = byId(store.getState().dms, dmId)
      if (dm) openActionMenu(x, y, { kind: 'dm', dm, where }, undefined, account)
    },
  }
}

// What happened to a contact's identity, as the words after their name.
export const noticeOf = (c: Contact) =>
  c.notice?.kind === 'moved'
    ? 'moved to a new device'
    : c.notice?.kind === 'reset'
      ? 'reset their P2P identity'
      : null

const peer = (place: P2pDm): Conversation => {
  const { app, account, room } = place
  const { useP2p } = app
  const { store } = account
  const scope: NotifyScope = { kind: 'p2p', room }
  const contactOf = (p: ReturnType<typeof useP2p.getState>) =>
    p.me ? byRoom(p.contacts, room, p.me) : undefined
  const state = (initial: boolean) =>
    built(
      () => {
        const p = initial ? useP2p.getInitialState() : useP2p.getState()
        const s = initial ? store.getInitialState() : store.getState()
        const c = contactOf(p)
        return [
          c,
          p.rooms[room],
          c ? p.presence[c.ik] : undefined,
          p.typing[room],
          s.typingOn,
          s.notifyPrefs,
          listedMentions(app, p).has(room),
        ] as const
      },
      ([c, summary, presence, typing, typingOn, prefs, mentioned]): ConversationState => {
        if (!c) return missing(scope)
        const mutual = c.state === 'mutual'
        const now = account.time.now()
        const muted = mutedOf(prefs, scope, now)
        const pings = mutual && summary && badgeOf(prefs, scope) ? summary.pings : 0
        return {
          ready: true,
          face: { kind: 'key', ik: c.ik },
          name: p2pName(displayName(c)),
          withUsername: false,
          scope: mutual ? scope : null,
          muted,
          unread: mutual && !!summary && summary.unread > 0 && !muted,
          pings,
          mentioned: !!pings && mentioned,
          typers: mutual && typingOn && (typing ?? []).includes(c.ik) ? [displayName(c)] : NONE,
          self: false,
          contact: {
            ik: c.ik,
            presence: presence ?? 'offline',
            state: c.state,
            shield: shieldOf(c),
            notice: noticeOf(c),
          },
        }
      }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const stops = [
          useP2p.subscribe(changed),
          store.subscribe(changed),
          listedStore(app).subscribe(changed),
        ]
        return () => stops.forEach(stop => stop())
      },
    },
    open: where => {
      const c = contactOf(useP2p.getState())
      if (!c) return
      if (c.state !== 'mutual') return app.p2p.openDialog({ kind: 'contact', ik: c.ik })
      void app.p2pDm.openDm(c.ik, where)
    },
    menu: (x, y) => {
      const p = useP2p.getState()
      const c = contactOf(p)
      if (c) peerContact.forIdentity(app).openContactMenu(x, y, c, p.me, account)
    },
  }
}

// A conversation of a DM place as lists show it: who, what is unread, and opening it.
export const conversation = defineFeature<Conversation>('conversation', {
  hostedServer: () => unsupported('A server is not a conversation'),
  p2pRoom: () => unsupported('A server is not a conversation'),
  hostedDm: hosted,
  p2pDm: peer,
})
