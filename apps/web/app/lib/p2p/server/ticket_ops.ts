import { bit, toWire } from '../../perms'
import { canView, rulesOf, SEND, VIEW } from '../acl/rules'
import { chanFactsOf, channelOf, memberOf } from '../state'
import type { ServerCtx } from './context'
import { roomDocs } from './docs'
import { editChannel, setOverwrite } from './emit'
import { ticketIntros, ticketsOf } from './kit_runs'
import { ServerError } from './types'

// The tickets of a room as its members work them. They are listed from the intros of the room's
// tickets docs; members who manage the channel close, reopen, add and remove people through the
// channel's overwrites and name, the way the runner opened it.

export interface RoomTicket {
  channel: string
  number: number
  opener: string
  status: 'open' | 'closed'
  // Milliseconds.
  openedAt: number
}

export type TicketOp =
  | { kind: 'close' }
  | { kind: 'reopen' }
  | { kind: 'add'; who: string }
  | { kind: 'remove'; who: string }

const CLOSED = 'closed-'

const nameOf = (c: Record<string, unknown>) => (typeof c.name === 'string' ? c.name : '')

// The tickets whose channels this device's member can view, newest first.
export async function roomTickets(cx: ServerCtx, room: string): Promise<RoomTicket[]> {
  const s = cx.sumOf(room)
  const facts = chanFactsOf(s)
  const out: RoomTicket[] = []
  for (const held of (await roomDocs(cx, room)).autos) {
    const kit = held.doc.gone ? null : ticketsOf(held.doc.body)
    if (!kit) continue
    const intros = await ticketIntros(
      cx,
      room,
      s,
      { id: held.doc.id, author: held.author },
      kit.category
    )
    intros.forEach((t, i) => {
      const c = channelOf(s, t.ch)
      if (!c || !canView(facts, cx.me, t.ch)) return
      out.push({
        channel: t.ch,
        number: i + 1,
        opener: t.opener,
        status: nameOf(c).startsWith(CLOSED) ? 'closed' : 'open',
        openedAt: t.at,
      })
    })
  }
  return out.sort((a, b) => b.openedAt - a.openedAt)
}

export async function ticketDo(cx: ServerCtx, room: string, ch: string, op: TicketOp) {
  const t = (await roomTickets(cx, room)).find(x => x.channel === ch)
  const s = cx.sumOf(room)
  const c = channelOf(s, ch)
  if (!t || !c) throw new ServerError('Not a ticket')
  const allow = VIEW | SEND | toWire(bit('ReadHistory'), rulesOf(s.rules))
  const name = nameOf(c)
  const plain = name.startsWith(CLOSED) ? name.slice(CLOSED.length) : name
  switch (op.kind) {
    case 'close':
      if (t.status === 'closed') return
      await setOverwrite(cx, room, ch, `u:${t.opener}`, 0, 0)
      await editChannel(cx, room, ch, { name: CLOSED + plain })
      return
    case 'reopen':
      if (t.status === 'open') return
      await editChannel(cx, room, ch, { name: plain })
      await setOverwrite(cx, room, ch, `u:${t.opener}`, allow, 0)
      return
    case 'add':
    case 'remove':
      if (op.who === t.opener) throw new ServerError("That is the ticket's opener")
      if (op.kind === 'add' && memberOf(s, op.who)?.m !== 'join')
        throw new ServerError('No such member')
      await setOverwrite(cx, room, ch, `u:${op.who}`, op.kind === 'add' ? allow : 0, 0)
  }
}
