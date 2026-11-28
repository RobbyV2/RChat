import type { ServerPassword } from '../api/gen'
import type { AccountSession } from '../client/session'
import { ask, sendTo } from '../asks'
import { codeUrl } from '../invite'
import { mayCreateInvite } from '../perms'
import { codeTtls, NEEDS_INVITER } from '../p2p/app'
import type { P2pApp } from '../p2p/app/runtime'
import { fieldMax } from '../p2p/event_v2'
import { CODE_DEATH_TEXT, CODE_PAUSED_TEXT, CODE_REVOKE_TEXT } from '../p2p/flows'
import { time } from '../platform/time'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import { myPerms } from '../selectors'
import type { RChatState } from '../store_types'
import { Perm, hasPerm } from '../types'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'

// Invites of a place as its invite dialog shows them: making one that ends after a while, the
// ones the reader may see (their own, or every one for who manages invites), and revoking.

export interface Lifetime {
  label: string
  ms: number
}

export interface InviteRow {
  id: string
  label: string
  // Made by the reader.
  mine: boolean
  // When it stops working (ms); null for never.
  ends: number | null
  state: 'live' | 'revoked' | 'ended'
  // The invite to share, where this device still has it.
  made: Made | null
  // A line under the row, for the reader.
  note: string | null
  revoke: boolean
}

// What a new invite is: a link to open, or a P2P code to paste.
export type Made = { kind: 'link'; url: string } | { kind: 'code'; text: string }

export interface InvitesState {
  ready: boolean
  // Why the reader can't make one here; null when they can.
  blocked: string | null
  lifetimes: Lifetime[]
  // What the dialog says above the form.
  line: string
  // What it says under the form.
  note: string | null
  rows: InviteRow[]
  // The reader sees only the invites they made.
  ownOnly: boolean
  // What a revoke means, for the question before it.
  revokeLine: string
  labelMax: number
}

export interface Invites {
  state: Live<InvitesState>
  // A new invite: what to share, or why it was refused.
  create: (ms: number, label: string) => Promise<{ made: Made } | { error: string }>
  revoke: (id: string) => Promise<string | null>
  // Loads the list while the dialog is open.
  watch: () => () => void
}

const LINE_HOSTED = 'Make a link and share it. Whoever opens it can join until it ends.'
const LINE_P2P = `Make a code and share it. ${NEEDS_INVITER} when someone uses it.`
const NEEDS_PROTECTED = 'Anyone can join this server by its name: share its link instead.'
const CLOSED = 'Nobody new can join this server.'
const NO_RIGHT = "You can't invite people here."
export const OWN_ONLY_NOTE = 'You see the invites you made.'
const REVOKE_HOSTED = 'Nobody can join with it after that.'

const HOUR = 3_600_000
const DAY = 24 * HOUR
const LIFETIMES: Lifetime[] = [
  { label: '1 hour', ms: HOUR },
  { label: '1 day', ms: DAY },
  { label: '7 days', ms: 7 * DAY },
  { label: '30 days', ms: 30 * DAY },
]

const errorOf = (e: unknown) =>
  e instanceof Error && e.message ? e.message : "Couldn't make the invite."

// A list read from the side, kept here while the dialog is open.
const cell = <T>() => {
  let value: T | null = null
  const heard = new Set<() => void>()
  return {
    get: () => value,
    set: (next: T | null) => {
      value = next
      for (const changed of heard) changed()
    },
    subscribe: (changed: () => void) => {
      heard.add(changed)
      return () => void heard.delete(changed)
    },
  }
}

// What you hold in `server` for invites: your own permissions and what @everyone holds there.
export const invitePerms = (s: RChatState, server: string) =>
  myPerms(s, server) | (s.servers[server]?.my_perms ?? 0n)

const hosted = (account: AccountSession, server: string): Invites => {
  const { store } = account
  const list = cell<{ rows: ServerPassword[]; me: string | null }>()
  const made = new Map<number, Made>()
  const load = () =>
    void sendTo(account, ask.listPasswords(server)).then(
      res => {
        const s = store.getState()
        list.set({ rows: res.passwords, me: s.me?.username ?? null })
      },
      () => list.set({ rows: [], me: null })
    )
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [s.servers[server], invitePerms(s, server), list.get()] as const
      },
      ([detail, perms, read]): InvitesState => {
        const manage = hasPerm(perms, Perm.ManageInvites)
        const blocked = !detail
          ? NO_RIGHT
          : !mayCreateInvite(perms, 'link')
            ? NO_RIGHT
            : !detail.has_password
              ? NEEDS_PROTECTED
              : detail.join_mode === 'closed' && !manage
                ? CLOSED
                : null
        return {
          ready: read !== null,
          blocked,
          lifetimes: LIFETIMES,
          line: LINE_HOSTED,
          note: null,
          ownOnly: !manage,
          revokeLine: REVOKE_HOSTED,
          labelMax: 100,
          rows: (read?.rows ?? [])
            .filter(r => r.kind === 'link')
            .map(r => {
              const mine = r.created_by !== null && r.created_by === read?.me
              return {
                id: String(r.id),
                label: r.label ?? '',
                mine,
                ends: r.expires_at === null ? null : r.expires_at * 1000,
                state: r.status === 'live' ? 'live' : r.status === 'revoked' ? 'revoked' : 'ended',
                made: made.get(r.id) ?? null,
                note: null,
                revoke: r.status === 'live' && (mine || manage),
              }
            }),
        }
      }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const stop = store.subscribe(changed)
        const off = list.subscribe(changed)
        return () => {
          stop()
          off()
        }
      },
    },
    create: async (ms, label) => {
      try {
        const res = await sendTo(
          account,
          ask.createPassword(server, {
            kind: 'link',
            expires_in: Math.round(ms / 1000),
            ...(label.trim() ? { label: label.trim() } : {}),
          })
        )
        if (!res.link) return { error: "Couldn't make the invite." }
        const link: Made = { kind: 'link', url: codeUrl(res.link.code, account.shareOrigin) }
        made.set(res.id, link)
        load()
        return { made: link }
      } catch (e) {
        return { error: errorOf(e) }
      }
    },
    revoke: async id => {
      try {
        await sendTo(account, ask.revokePassword(server, Number(id)))
        load()
        return null
      } catch (e) {
        return errorOf(e)
      }
    },
    watch: () => {
      load()
      return () => list.set(null)
    },
  }
}

interface PeerCode {
  hash: string
  exp: number
  revoked: boolean
  label: string
  by: string
  text: string | null
  paused?: true
}

const peer = (app: P2pApp, room: string): Invites => {
  const { useP2p, p2pServer, p2p } = app
  const list = cell<PeerCode[]>()
  const load = () =>
    void p2pServer.codes(room).then(
      rows => list.set(rows ?? []),
      () => list.set([])
    )
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        return [s.servers[room], s.me, list.get(), p2p.limits()] as const
      },
      ([v, me, read, lim]): InvitesState => {
        const now = time().now()
        const manage = !!v && viewCan(v, P.ManageServer)
        const below = (ik: string) => v?.members.some(m => m.ik === ik && m.below) ?? false
        return {
          ready: read !== null,
          blocked: !v || !viewCan(v, P.Invite) ? NO_RIGHT : null,
          lifetimes: codeTtls(lim.server),
          line: LINE_P2P,
          note: CODE_DEATH_TEXT,
          ownOnly: false,
          revokeLine: CODE_REVOKE_TEXT,
          labelMax: fieldMax(lim.display.label),
          rows: (read ?? []).map(c => {
            const live = !c.revoked && c.exp > now
            const mine = c.by === me
            return {
              id: c.hash,
              label: c.label,
              mine,
              ends: c.exp,
              state: c.revoked ? 'revoked' : live ? 'live' : 'ended',
              made: c.text === null ? null : { kind: 'code', text: c.text },
              note: live && c.paused ? CODE_PAUSED_TEXT : null,
              revoke: live && (mine || (manage && below(c.by))),
            }
          }),
        }
      }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const stop = useP2p.subscribe(changed)
        const off = list.subscribe(changed)
        return () => {
          stop()
          off()
        }
      },
    },
    create: async (ms, label) => {
      const text = await p2pServer.issueCode(room, ms, label)
      load()
      return text ? { made: { kind: 'code', text } } : { error: "Couldn't make the invite." }
    },
    revoke: async id => {
      await p2pServer.revokeCode(room, id)
      load()
      return null
    },
    watch: () => {
      load()
      return () => list.set(null)
    },
  }
}

// Making, listing and revoking a server's or a room's invites.
export const invites = defineFeature<Invites>('invites', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
