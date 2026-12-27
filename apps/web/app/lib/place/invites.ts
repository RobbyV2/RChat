import type { JoinPause, ServerPassword } from '../api/gen'
import type { AccountSession } from '../client/session'
import { ask, sendTo } from '../asks'
import { codeUrl } from '../invite'
import { mayCreateInvite } from '../perms'
import { passwordWindow } from '../passwords'
import { NEEDS_INVITER } from '../p2p/app'
import type { P2pApp } from '../p2p/app/runtime'
import { fieldMax } from '../p2p/event_v2'
import { CODE_DEATH_TEXT, CODE_PAUSED_TEXT, CODE_REVOKE_TEXT } from '../p2p/flows'
import { time } from '../platform/time'
import type { Time } from '../clock'
import { viewCan } from '../p2p/roles'
import { P } from '../p2p/state'
import { memberState, myPerms } from '../selectors'
import type { RChatState } from '../store_types'
import { inviteChoices, roomPaused, type InviteSide, type RoomPause } from '../invite_rules'
import { p2pName, personCalled, personName, type NameValue } from '../names'
import { shownUser } from '../people'
import { Perm, hasPerm } from '../types'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'
import { ops } from '../api/gen'

// Invites of a place as its invite dialog shows them: making one that ends after a while, the
// ones the reader may see (their own, or every one for who manages invites), and revoking.

export interface Lifetime {
  label: string
  // Null: never ends.
  ms: number | null
}

export interface InviteRow {
  id: string
  label: string
  // Made by the reader.
  mine: boolean
  guestsOnly: boolean
  // When it stops working (ms); null for never.
  ends: number | null
  state: 'live' | 'revoked' | 'ended'
  // The invite to share, where this device still has it.
  made: Made | null
  // A line under the row, for the reader.
  note: string | null
  revoke: boolean
  uses: number
  // Null: no limit.
  max: number | null
  // The channel it lands in.
  channel: string | null
  // Who made it (a username or an identity key) and their name; null when nobody named made it.
  maker: string | null
  makerName: NameValue | null
  // The last characters of another member's link, to tell links apart.
  tail: string | null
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
  side: InviteSide
  // The reader sees and revokes everyone's invites.
  manage: boolean
  // Invites are paused now, until when (ms; null until resumed); null while they aren't.
  paused: RoomPause | null
  // The reader may pause and resume them.
  canPause: boolean
  // What guest visits allow here, or null when they are unavailable.
  guestVisits: string | null
  // The use limits the dialog offers (null: no limit), and the lifetime a new link takes.
  uses: (number | null)[]
  defaultLifetime: number
}

export interface MakeOpts {
  ms: number | null
  uses: number | null
  label?: string
  channel?: string | null
  guestsOnly?: boolean
}

// Someone the dialog sends the invite to: a DM or a friend on hosted servers, a contact in P2P
// rooms.
export interface SendTarget {
  key: string
  name: NameValue
}

export interface Invites {
  state: Live<InvitesState>
  // A new invite: what to share, or why it was refused.
  create: (o: MakeOpts) => Promise<{ made: Made } | { error: string }>
  revoke: (id: string) => Promise<string | null>
  targets: () => SendTarget[]
  // Sends `made` to a target; null once it is sent, else why not.
  send: (key: string, made: Made) => Promise<string | null>
  // Revokes every live invite `maker` made; null once done, else why not.
  revokeAll: (maker: string) => Promise<string | null>
  // Pauses every way in for `hours` (1, 6 or 24; null until resumed), or resumes.
  pause: (hours: number | null) => Promise<string | null>
  resume: () => Promise<string | null>
  // Loads the list while the dialog is open.
  watch: () => () => void
}

const LINE_HOSTED = 'Make a link and share it. Whoever opens it can join until it ends.'
const LINE_P2P = `Make a code and share it. ${NEEDS_INVITER} when someone uses it.`
const CLOSED = 'This server is closed to new members.'
const NO_RIGHT = "You can't invite people here."
export const OWN_ONLY_NOTE = 'You see the invites you made.'
const REVOKE_HOSTED = 'Nobody can join with it after that.'
const STOPPED_LEFT = 'Stopped: whoever made it left the server.'
const STOPPED_MINE = "Stopped: you can't invite people here now."
const STOPPED_THEIRS = "Stopped: whoever made it can't invite people here now."

// A hosted server's pause as the server says it (Unix seconds), while it holds.
const pausedOf = (p: { until: number | null } | null | undefined): RoomPause | null =>
  p ? { until: p.until === null ? null : p.until * 1000 } : null

const guestVisitsLine = (chat: boolean, voice: boolean) => {
  if (chat && voice) return 'Guests can read, chat and join voice.'
  if (chat) return 'Guests can read and chat.'
  if (voice) return 'Guests can read and join voice.'
  return 'Guests can read.'
}

const choicesOf = (side: InviteSide) => {
  const c = inviteChoices(side)
  return {
    lifetimes: c.lifetimes.map(l => ({
      label: l.label,
      ms: l.secs === null ? null : l.secs * 1000,
    })),
    uses: c.uses,
    defaultLifetime: c.defaultLifetime,
  }
}

const errorOf = (e: unknown) =>
  e instanceof Error && e.message ? e.message : "Couldn't make the invite."

// The settings section and invite dialog can watch the same list. Only the latest read can
// update it, and closing the last view releases its rows.
const watchedList = <T>(read: () => Promise<T>, empty: T) => {
  let value: T | null = null
  let viewers = 0
  let revision = 0
  const heard = new Set<() => void>()
  const set = (next: T | null) => {
    value = next
    for (const changed of heard) changed()
  }
  const refresh = () => {
    if (!viewers) return
    const mine = ++revision
    const accept = (rows: T) => {
      if (mine === revision) set(rows)
    }
    void read().then(accept, () => accept(empty))
  }
  return {
    get: () => value,
    refresh,
    watch: () => {
      viewers++
      refresh()
      return () => {
        if (--viewers === 0) {
          revision++
          set(null)
        }
      }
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

// Notify each open view when the stored pause ends, including when its server is otherwise idle.
const withPauseExpiry = (source: Live<InvitesState>, clock: Time): Live<InvitesState> => {
  const read = (get: () => InvitesState) =>
    built(
      () => {
        const state = get()
        return [state, roomPaused(state.paused, clock.now())] as const
      },
      ([state, paused]) => (paused || !state.paused ? state : { ...state, paused: null })
    )
  return {
    get: read(source.get),
    initial: read(source.initial ?? source.get),
    subscribe: changed => {
      let stopTimer: (() => void) | undefined
      const schedule = () => {
        stopTimer?.()
        const end = source.get().paused?.until
        const delay = end == null ? 0 : end - clock.now()
        if (delay > 0) stopTimer = clock.after(Math.min(delay, 2_147_483_647), update)
      }
      const update = () => {
        schedule()
        changed()
      }
      const stop = source.subscribe(update)
      schedule()
      return () => {
        stop()
        stopTimer?.()
      }
    },
  }
}

const hosted = (account: AccountSession, server: string): Invites => {
  const { store } = account
  const list = watchedList<{ rows: ServerPassword[]; me: string | null }>(
    async () => {
      const res = await passwordWindow(account, server)
      return { rows: res.passwords, me: store.getState().me?.username ?? null }
    },
    { rows: [], me: null }
  )
  const made = new Map<number, Made>()
  const changePause = async (write: () => Promise<JoinPause | undefined>) => {
    const mark = account.lifetime.sessionMark()
    const before = store.getState().servers[server]?.joins_paused
    try {
      const pause = await write()
      store.setState(s => {
        const detail = s.servers[server]
        if (!detail || mark !== account.lifetime.sessionMark() || detail.joins_paused !== before)
          return s
        return { servers: { ...s.servers, [server]: { ...detail, joins_paused: pause } } }
      })
      return null
    } catch (e) {
      return errorOf(e)
    }
  }
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [s.servers[server], invitePerms(s, server), list.get(), s.settings] as const
      },
      ([detail, perms, read, settings]): InvitesState => {
        const manage = hasPerm(perms, Perm.ManageInvites)
        const blocked = !detail
          ? NO_RIGHT
          : !mayCreateInvite(perms, 'link')
            ? NO_RIGHT
            : detail.join_mode === 'closed' && !manage
              ? CLOSED
              : null
        return {
          ready: read !== null,
          blocked,
          ...choicesOf('hosted'),
          side: 'hosted',
          manage,
          paused: pausedOf(detail?.joins_paused),
          canPause: manage && server !== 'rchat',
          guestVisits: settings.guests_enabled
            ? guestVisitsLine(
                !!settings.guest_chat_enabled && !!detail?.guest_chat,
                !!settings.guest_voice_enabled && !!detail?.guest_voice
              )
            : null,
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
                guestsOnly: r.guests_only === true,
                ends: r.expires_at === null ? null : r.expires_at * 1000,
                state: r.status === 'live' ? 'live' : r.status === 'revoked' ? 'revoked' : 'ended',
                made:
                  mine && r.link
                    ? { kind: 'link', url: codeUrl(r.link.code, account.shareOrigin) }
                    : (made.get(r.id) ?? null),
                note:
                  r.stopped === 'maker_left'
                    ? STOPPED_LEFT
                    : r.stopped === 'maker_cant_invite'
                      ? mine
                        ? STOPPED_MINE
                        : STOPPED_THEIRS
                      : null,
                revoke: r.status === 'live' && (mine || manage),
                uses: r.uses,
                max: r.max_uses,
                channel:
                  r.channel_id === undefined || r.channel_id === null ? null : String(r.channel_id),
                maker: r.created_by,
                makerName: r.created_by
                  ? personCalled(
                      memberState(store.getState(), server, r.created_by)?.display_name ??
                        r.created_by,
                      r.created_by
                    )
                  : null,
                tail: r.tail,
              }
            }),
        }
      }
    )
  return {
    state: withPauseExpiry(
      {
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
      account.time
    ),
    create: async ({ ms, uses, label = '', channel = null, guestsOnly = false }) => {
      try {
        const res = await sendTo(
          account,
          ask.call(ops.create_password, {
            path: { name: server },
            body: {
              kind: 'link',
              ...(guestsOnly ? { guests_only: true } : {}),
              ...(ms === null ? {} : { expires_in: Math.round(ms / 1000) }),
              ...(uses === null ? {} : { max_uses: uses }),
              ...(channel === null ? {} : { channel_id: Number(channel) }),
              ...(label.trim() ? { label: label.trim() } : {}),
            },
          })
        )
        if (!res.link) return { error: "Couldn't make the invite." }
        const link: Made = { kind: 'link', url: codeUrl(res.link.code, account.shareOrigin) }
        made.set(res.id, link)
        list.refresh()
        return { made: link }
      } catch (e) {
        return { error: errorOf(e) }
      }
    },
    revoke: async id => {
      try {
        await sendTo(
          account,
          ask.call(ops.revoke_password, { path: { name: server, id: Number(id) } })
        )
        list.refresh()
        return null
      } catch (e) {
        return errorOf(e)
      }
    },
    targets: () => {
      const s = store.getState()
      const dms = s.dms
        .filter(d => !d.is_self && !d.closed)
        .sort((a, b) => (b.last_message_at ?? 0) - (a.last_message_at ?? 0))
      const withDm = new Set(dms.map(d => d.other.username))
      return [
        ...dms.map(d => ({ key: `dm:${d.id}`, name: personName(shownUser(d.other, null)) })),
        ...s.friends.list
          .filter(f => !withDm.has(f.user.username))
          .map(f => ({ key: `u:${f.user.username}`, name: personName(shownUser(f.user, null)) })),
      ]
    },
    revokeAll: async maker => {
      try {
        await sendTo(
          account,
          ask.call(ops.revoke_links_of, { path: { name: server }, body: { created_by: maker } })
        )
        list.refresh()
        return null
      } catch (e) {
        return errorOf(e)
      }
    },
    pause: hours =>
      changePause(() =>
        sendTo(account, ask.call(ops.pause_invites, { path: { name: server }, body: { hours } }))
      ),
    resume: () =>
      changePause(async () => {
        await sendTo(account, ask.call(ops.resume_invites, { path: { name: server } }))
        return undefined
      }),
    send: async (key, m) => {
      if (m.kind !== 'link') return "Couldn't send the invite."
      try {
        const dm = key.startsWith('dm:')
          ? Number(key.slice(3))
          : (await sendTo(account, ask.call(ops.open_dm, { body: { username: key.slice(2) } }))).id
        await sendTo(account, ask.sendDmMessage(dm, m.url))
        return null
      } catch (e) {
        return e instanceof Error && e.message ? e.message : "Couldn't send the invite."
      }
    },
    watch: list.watch,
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
  uses?: number
  max?: number
  ch?: string
}

const peer = (app: P2pApp, room: string): Invites => {
  const { useP2p, p2pServer, p2p } = app
  const list = watchedList<PeerCode[]>(async () => (await p2pServer.codes(room)) ?? [], [])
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
          ...choicesOf('p2p'),
          side: 'p2p',
          manage,
          paused: v?.pause ?? null,
          canPause: manage,
          guestVisits: null,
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
              guestsOnly: false,
              ends: c.exp,
              state: c.revoked ? 'revoked' : live ? 'live' : 'ended',
              made: c.text === null ? null : { kind: 'code', text: c.text },
              note: live && c.paused ? CODE_PAUSED_TEXT : null,
              revoke: live && (mine || (manage && below(c.by))),
              uses: c.uses ?? 0,
              max: c.max ?? null,
              channel: c.ch ?? null,
              maker: c.by,
              makerName: p2pName(v?.members.find(m => m.ik === c.by)?.name ?? 'Member', mine),
              tail: null,
            }
          }),
        }
      }
    )
  return {
    state: withPauseExpiry(
      {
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
      time()
    ),
    create: async ({ ms, uses, label = '', channel = null, guestsOnly = false }) => {
      if (guestsOnly) return { error: 'Guest visits need a hosted server.' }
      const ttl = ms ?? inviteChoices('p2p').lifetimes.at(-1)?.secs ?? 0
      try {
        const text = await p2pServer.issueCode(
          room,
          ms ?? ttl * 1000,
          label,
          {
            ...(channel === null ? {} : { ch: channel }),
            ...(uses === null ? {} : { max: uses }),
          },
          true
        )
        list.refresh()
        return text ? { made: { kind: 'code', text } } : { error: "Couldn't make the invite." }
      } catch (e) {
        return { error: errorOf(e) }
      }
    },
    // The room's dialog invites contacts itself (`add {to}`), so it lists none here.
    targets: () => [],
    pause: hours => p2pServer.pauseInvites(room, hours),
    resume: () => p2pServer.resumeInvites(room),
    revokeAll: async maker => {
      const v = useP2p.getState().servers[room]
      const mine = maker === useP2p.getState().me
      const below = v?.members.some(m => m.ik === maker && m.below) ?? false
      if (!v || !(mine || (viewCan(v, P.ManageServer) && below))) return NO_RIGHT
      const now = time().now()
      for (const c of (await p2pServer.codes(room)) ?? [])
        if (c.by === maker && !c.revoked && c.exp > now) await p2pServer.revokeCode(room, c.hash)
      list.refresh()
      return null
    },
    send: async key => {
      const done = await p2pServer.invite(room, key)
      return done === null ? "Couldn't send the invite." : null
    },
    revoke: async id => {
      await p2pServer.revokeCode(room, id)
      list.refresh()
      return null
    },
    watch: list.watch,
  }
}

// Making, listing and revoking a server's or a room's invites.
export const invites = defineFeature<Invites>('invites', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
