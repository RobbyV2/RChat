import { ops } from '../api/gen'
import { missing } from '../api_errors'
import { operation, sendTo } from '../asks'
import type { Page } from '../load'
import { p2pName, personCalled, type NameValue } from '../names'
import { P } from '../p2p/acl/rules'
import type { RoomTicket, TicketOp } from '../p2p/server/ticket_ops'
import { viewCan } from '../p2p/roles'
import { defineFeature, notInDms } from './feature'
import { fromStore, type Live } from './live'
import type { HostedServer, P2pRoom } from './place'

// The tickets of a server as its screens use them, the same on both sides: the page of tickets
// the viewer can view, the ticket of a channel and what the viewer may do to it. On a P2P server
// the members who manage the channel work its tickets through its overwrites, and nobody claims.

export type TicketStatus = 'open' | 'closed'

export interface TicketLine {
  channel: string
  number: number
  opener: NameValue | null
  status: TicketStatus
  claimedBy: NameValue | null
  // Unix seconds.
  openedAt: number
  closeReason: string | null
}

// A channel's ticket and what the viewer may do to it.
export interface TicketHere {
  ticket: TicketLine
  close: boolean
  staff: boolean
}

export interface TicketsAt {
  side: 'hosted' | 'p2p'
  list: (status: TicketStatus, before: string | null) => Promise<Page<TicketLine>>
  // Null when the channel is not a ticket's, or the viewer can't see it.
  here: (channel: string) => Promise<TicketHere | null>
  // Null where nobody claims.
  claim: ((channel: string) => Promise<unknown>) | null
  close: (channel: string, reason: string) => Promise<unknown>
  reopen: (channel: string) => Promise<unknown>
  // `who`: a username, or a P2P member's name.
  add: (channel: string, who: string) => Promise<unknown>
  remove: (channel: string, who: string) => Promise<unknown>
  open: (channel: string) => void
  // Changes when a channel of the server does.
  changed: Live<unknown>
}

export const PAGE = 50

const hosted = (place: HostedServer): TicketsAt => {
  const { account, server } = place
  const { store } = account
  const call = <T>(ask: Parameters<typeof sendTo<T>>[1]) => sendTo(account, ask)
  const name = (who: string | null) => (who === null ? null : personCalled(who, who))
  const line = (t: {
    channel_id: number | null
    number: number
    opener: string | null
    status: string
    claimed_by: string | null
    opened_at: number
    close_reason: string | null
  }): TicketLine => ({
    channel: String(t.channel_id ?? ''),
    number: t.number,
    opener: name(t.opener),
    status: t.status === 'closed' ? 'closed' : 'open',
    claimedBy: name(t.claimed_by),
    openedAt: t.opened_at,
    closeReason: t.close_reason,
  })
  const id = (channel: string) => ({ id: Number(channel) })
  return {
    side: 'hosted',
    list: async (status, before) => {
      const page = await call(
        operation(ops.list_tickets, {
          path: { name: server },
          query: { status, ...(before === null ? {} : { before: Number(before) }) },
        })
      )
      return {
        items: page.tickets.filter(t => t.channel_id !== null).map(line),
        next: page.next === null ? null : String(page.next),
      }
    },
    here: async channel => {
      try {
        const t = await call(operation(ops.get_ticket, { path: id(channel) }))
        return { ticket: line(t.ticket), close: t.opener || t.staff, staff: t.staff }
      } catch (e) {
        if (missing(e)) return null
        throw e
      }
    },
    claim: channel => call(operation(ops.claim_ticket, { path: id(channel) })),
    close: (channel, reason) =>
      call(
        operation(ops.close_ticket, {
          path: id(channel),
          body: reason.trim() ? { reason: reason.trim() } : {},
        })
      ),
    reopen: channel => call(operation(ops.reopen_ticket, { path: id(channel) })),
    add: (channel, who) =>
      call(
        operation(ops.add_ticket_person, {
          path: { ...id(channel), username: who.trim().toLowerCase() },
        })
      ),
    remove: (channel, who) =>
      call(
        operation(ops.remove_ticket_person, {
          path: { ...id(channel), username: who.trim().toLowerCase() },
        })
      ),
    open: channel => void store.getState().openChannel(server, Number(channel)),
    changed: fromStore(store, s => s.servers[server]?.channels),
  }
}

const peer = (place: P2pRoom): TicketsAt => {
  const { app, room } = place
  const view = () => app.useP2p.getState().servers[room]
  const nameOf = (ik: string) =>
    p2pName(view()?.members.find(m => m.ik === ik)?.name ?? ik.slice(0, 8))
  const line = (t: RoomTicket): TicketLine => ({
    channel: t.channel,
    number: t.number,
    opener: nameOf(t.opener),
    status: t.status,
    claimedBy: null,
    openedAt: Math.floor(t.openedAt / 1000),
    closeReason: null,
  })
  const all = async () => (await app.p2pServer.tickets(room)) ?? []
  const act = (channel: string, op: TicketOp) => app.p2pServer.ticketDo(room, channel, op)
  const keyOf = (who: string) => {
    const want = who.trim().toLowerCase()
    return (
      view()?.members.find(m => m.ik === who.trim() || m.name.toLowerCase() === want)?.ik ??
      who.trim()
    )
  }
  const manages = () => {
    const v = view()
    return !!v && viewCan(v, P.ManageChannels)
  }
  return {
    side: 'p2p',
    list: async (status, before) => {
      const shown = (await all())
        .filter(t => t.status === status)
        .filter(t => before === null || t.openedAt < Number(before))
      const page = shown.slice(0, PAGE)
      return {
        items: page.map(line),
        next: shown.length > PAGE ? String(page[page.length - 1].openedAt) : null,
      }
    },
    here: async channel => {
      const t = (await all()).find(x => x.channel === channel)
      return t ? { ticket: line(t), close: manages(), staff: manages() } : null
    },
    claim: null,
    close: channel => act(channel, { kind: 'close' }),
    reopen: channel => act(channel, { kind: 'reopen' }),
    add: (channel, who) => act(channel, { kind: 'add', who: keyOf(who) }),
    remove: (channel, who) => act(channel, { kind: 'remove', who: keyOf(who) }),
    open: channel => void app.p2pServer.openChannel(channel),
    changed: fromStore(app.useP2p, s => s.servers[room]?.channels),
  }
}

export const tickets = defineFeature<TicketsAt>('tickets', {
  hostedServer: hosted,
  p2pRoom: peer,
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})

// A ticket's number as its channel name shows it.
export const ticketNumber = (n: number) => String(n).padStart(4, '0')
