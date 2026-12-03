import { ask, sendTo } from '../asks'
import {
  auditQuery,
  changesOf,
  factsOf,
  fieldLabel,
  groupOf,
  isNameFact,
  isNameValue,
  sentence,
  valueText,
  type AuditFilters,
  type AuditGroup,
} from '../audit'
import { automationBy, logLines, type LogEvent } from '../audit_format'
import type { AccountSession } from '../client/session'
import { fromPages, type PagesSource } from '../load'
import {
  p2pName,
  personCalled,
  personName,
  serverCalled,
  labellerFor,
  type NameValue,
  type Label,
} from '../names'
import type { P2pApp } from '../p2p/app/runtime'
import type { MemberView } from '../p2p/server'
import { ownsP2pServer } from '../p2p/server/types'
import { permItems } from '../perm_source'
import { shownUser } from '../people'
import { time } from '../platform/time'
import { lookOf } from '../server_profile'
import { maskOf } from '../store'
import type { RChatState } from '../store_types'
import type { AuditEntry } from '../types'
import { defineFeature, notInDms } from './feature'
import { constant, type Live } from './live'

// A piece of what a log line says: plain text, or a name (drawn as the place draws names).
export type LogPart = { text: string } | { name: NameValue | Label; withUsername?: boolean }

// A value a line shows beside its label: plain text, or a name.
export type LogValue = { text: string; covered: boolean } | { name: NameValue }

export interface LogChange {
  label: string
  before: LogValue | null
  after: LogValue | null
  // The colors before and after, for a color field.
  colors: [string | null, string | null] | null
}

// One line of a server's or a room's log.
export interface LogEntry {
  key: string
  group: AuditGroup | null
  // Who did it, by key, where the place draws them with their room picture.
  actor: { ik: string; of: readonly MemberView[] } | null
  parts: LogPart[]
  // When (ms).
  at: number
  // The details are left out for the reader.
  hidden: boolean
  // What it did is not in force any more.
  undone: boolean
  reason: { text: string; own: boolean } | null
  facts: { label: string; value: LogValue }[]
  changes: LogChange[]
}

export interface ModlogState {
  ready: boolean
  // The log takes filters (by action, actor, target and dates).
  filters: boolean
  // What it says under the oldest line.
  end: string | null
}

export interface Modlog {
  state: Live<ModlogState>
  // The lines `filters` keep, newest first, a page at a time.
  entries: (filters: AuditFilters) => PagesSource<LogEntry>
}

const color = (field: string, v: unknown) =>
  field.endsWith('color') && typeof v === 'string' ? v : null

// A hosted audit entry as a log line, the people in it as `server` shows them now.
export const hostedEntry = (
  account: AccountSession,
  server: string | null,
  entry: AuditEntry,
  s: RChatState = account.store.getState()
): LogEntry => {
  const value = (field: string, v: unknown): LogValue => ({
    text: valueText(field, v),
    covered: isNameValue(entry, field),
  })
  return {
    key: String(entry.id),
    group: groupOf(entry.action),
    actor: null,
    parts: sentence(entry).map(p => {
      if (!p.name) return { text: p.text }
      if (p.person) {
        const ref = {
          username: p.by ?? '',
          display_name: p.text,
          avatar_kind: 'identicon' as const,
          avatar_color: null,
          avatar_image: null,
        }
        return {
          name: personName(
            shownUser(ref, server === null ? null : lookOf(s, { server }, ref.username))
          ),
          withUsername: true,
        }
      }
      return { name: p.server ? serverCalled(p.text) : personCalled(p.text, p.by) }
    }),
    at: entry.created_at * 1000,
    hidden: entry.hidden,
    undone: false,
    reason: null,
    facts: entry.hidden
      ? []
      : factsOf(entry).map(([label, v]) => ({
          label,
          value: { text: v, covered: isNameFact(label) },
        })),
    changes: entry.hidden
      ? []
      : changesOf(entry).map(c => ({
          label: fieldLabel(c.field),
          before: c.before === null ? null : value(c.field, c.before),
          after: c.after === null && c.before !== null ? null : value(c.field, c.after),
          colors:
            color(c.field, c.before) || color(c.field, c.after)
              ? [color(c.field, c.before), color(c.field, c.after)]
              : null,
        })),
  }
}

const hosted = (account: AccountSession, server: string): Modlog => ({
  state: constant({ ready: true, filters: true, end: 'Entries are kept for 90 days.' }),
  entries: filters => {
    const query = auditQuery(filters)
    return fromPages(
      time(),
      async cursor => {
        const page = await sendTo(account, ask.listAudit(server, cursor, query))
        return { items: page.items.map(e => hostedEntry(account, server, e)), next: page.next }
      },
      e => e.key
    )
  },
})

// Who a P2P log line says did it: the poster, or the automation they ran it for.
const actorOf = (auto: string | null, poster: NameValue): LogPart[] => {
  if (auto === null) return [{ name: poster }]
  const [before, after] = automationBy(auto, 'run by')
  return [{ text: before }, { name: poster }, { text: after }]
}

const peer = (app: P2pApp, room: string): Modlog => {
  const { useP2p, p2p, p2pServer, memberName } = app
  const site = app.owner.store
  const linesOf = (events: LogEvent[], roleNames: Record<string, string>): LogEntry[] => {
    const v = useP2p.getState().servers[room]
    const me = useP2p.getState().me
    if (!v) return []
    const account = site.getState()
    const mask = maskOf(account, ownsP2pServer(v, me))
    const say = labellerFor(account.streamer, maskOf(account), who => who === me)
    const name = (ik: string) => p2pName(memberName(room, ik), ik === me)
    return logLines(events, {
      member: ik => say(name(ik), 'a member'),
      role: id => {
        const named = v.roles.find(r => r.id === id)?.name ?? roleNames[id]
        return named === undefined ? null : mask(named)
      },
      channel: id => {
        const c = v.channels.find(x => x.id === id)
        if (c) return c.kind === 'voice' ? mask(c.name) : `#${mask(c.name)}`
        const cat = v.categories.find(x => x.id === id)
        return cat ? mask(cat.name) : null
      },
      text: mask,
      items: permItems(v.rules),
      reasonMax: p2p.limits().display.reason,
      timed: v.timeouts === true,
    }).map(l => ({
      key: l.id,
      group: null,
      actor: { ik: l.a, of: v.members },
      parts: [
        ...actorOf(l.auto === null ? null : mask(l.auto), name(l.a)),
        { text: ` ${l.act}` },
        ...(l.target === null
          ? []
          : l.targetKind === 'member'
            ? [{ text: ' ' }, { name: p2pName(l.target) }]
            : [{ text: ` ${l.target}` }]),
      ],
      at: l.at,
      hidden: false,
      undone: l.undone,
      reason: l.reason === null ? null : { text: l.reason, own: l.a === me },
      facts: l.facts.map(([label, val]) => ({
        label,
        value: label === 'For' ? { name: p2pName(val) } : { text: val, covered: false },
      })),
      changes: [],
    }))
  }
  return {
    state: constant({ ready: true, filters: false, end: null }),
    entries: () => {
      const source = fromPages(
        time(),
        async cursor => {
          const page = await p2pServer.moderationLog(room, cursor === null ? null : Number(cursor))
          if (!page) return { items: [], next: null }
          return {
            items: linesOf(page.events, page.roleNames),
            next: page.next === null ? null : String(page.next),
          }
        },
        e => e.key
      )
      // New events in the room start the log over at the newest.
      let seq = useP2p.getState().servers[room]?.seq
      return {
        ...source,
        subscribe: changed => {
          const off = source.subscribe(changed)
          const stop = useP2p.subscribe(s => {
            const now = s.servers[room]?.seq
            if (now === seq) return
            seq = now
            source.refresh()
          })
          return () => {
            off()
            stop()
          }
        },
      }
    },
  }
}

// The log of what a server's or a room's managers changed.
export const modlog = defineFeature<Modlog>('modlog', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
