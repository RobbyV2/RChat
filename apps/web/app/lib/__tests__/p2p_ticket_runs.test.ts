import { afterEach, describe, expect, test } from 'bun:test'
import { p2pAutomations } from '../automation_source'
import { canView } from '../p2p/acl/rules'
import type { ServerCtx } from '../p2p/server/context'
import { send } from '../p2p/server/messages'
import { chanFactsOf, channelOf } from '../p2p/state'
import { loadAutomation } from './helpers/automation'
import {
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopAll,
  type Member,
} from './p2p_server_net'

// The tickets kit on a P2P server: a press on the panel's button makes a channel in the kit's
// category that only the presser and the staff roles see, and posts the intro there; members who
// manage the channel add and remove people, close and reopen it. A member's own post that claims
// to be an intro counts for nothing.

describe('tickets on the net', () => {
  afterEach(() => stopAll())

  test('a press opens one private numbered ticket per member', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    for (const m of [b, c]) await joinWithCode(clock, a, room, m)
    const helpers = await a.servers.roles.createRole(room, {
      name: 'Helpers',
      color: null,
      bits: 0,
    })
    const support = await a.servers.categories.createCategory(room, 'Support')
    const ch = general(a, room)
    const automations = p2pAutomations(a.servers, room)
    const ids: string[] = []
    for (const doc of [
      {
        name: 'Panel',
        trigger: { type: 'message_sent' },
        conditions: [{ type: 'keywords', list: ['panel'] }],
        actions: [
          {
            aid: 'p',
            type: 'send_message',
            channel: { channel: ch },
            text: 'Need help?',
            components: [[{ type: 'button', cid: 'tickets', label: 'Open', do: 'run' }]],
          },
        ],
      },
      {
        name: 'Tickets',
        trigger: { type: 'component', panel: 'tickets' },
        actions: [{ aid: 't', type: 'open_ticket' }],
        kit: {
          kit: 'tickets',
          category: support,
          staff_roles: [helpers],
          name: 'ticket-{count}',
          max_open_per_member: 1,
          intro: 'We will help',
          close_after_days: 1,
        },
      },
    ]) {
      const saved = await automations.create(doc)
      if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
      ids.push(saved.ok.id)
    }
    const desk = ids[1]
    const faq = await a.servers.addChannelIn(room, 'faq', support)
    await pump(
      clock,
      async () => (await c.servers.docs.roomDocs(room)).autos.length === 2,
      'Cora has the docs',
      1_000
    )
    await pump(
      clock,
      async () => !!channelOf(c.servers.sumOf(room), faq),
      'Cora sees the faq',
      1_000
    )
    await send(c.servers as unknown as ServerCtx, room, {
      ch: faq,
      body: 'not a ticket',
      auto: { via: desk, slot: `${desk}:ticket:${c.node.ik}:forged` },
    })
    await c.servers.messages.send(room, { ch, body: 'panel please' })
    const posts = async (m: Member, at: string) =>
      (await m.servers.loadChannel(room, at, { limit: 10_000 })).messages.filter(x => !x.system)
    const panel = async () => (await posts(c, ch)).find(x => x.body === 'Need help?')
    await pump(clock, async () => !!(await panel()), 'the panel is posted', 1_000)
    await clock.advance(30_000)
    const target = (await panel())?.id as string
    const tickets = () =>
      Object.entries(a.servers.sumOf(room).chcats)
        .filter(
          ([id, x]) => id !== faq && x.cat === support && !!channelOf(a.servers.sumOf(room), id)
        )
        .map(([id]) => id)
    await c.servers.press(room, target, 'tickets')
    await pump(
      clock,
      async () => {
        const [t] = tickets()
        return !!t && (await posts(a, t)).some(x => x.body === 'We will help')
      },
      'the ticket opens with its intro',
      1_000
    )
    const [ticket] = tickets()
    const s = a.servers.sumOf(room)
    expect(channelOf(s, ticket)?.name).toBe('ticket-0001')
    const facts = chanFactsOf(s)
    expect(canView(facts, c.node.ik, ticket)).toBe(true)
    expect(canView(facts, b.node.ik, ticket)).toBe(false)
    const sees = (m: Member) => canView(chanFactsOf(a.servers.sumOf(room)), m.node.ik, ticket)
    const listed = async () =>
      (await a.servers.tickets.roomTickets(room)).map(t => [t.number, t.status])
    expect(await listed()).toEqual([[1, 'open']])

    await a.servers.tickets.ticketDo(room, ticket, { kind: 'add', who: b.node.ik })
    await pump(clock, async () => sees(b), 'Bob is added', 1_000)
    await a.servers.tickets.ticketDo(room, ticket, { kind: 'remove', who: b.node.ik })
    await pump(clock, async () => !sees(b), 'and removed', 1_000)
    const refused = await a.servers.tickets
      .ticketDo(room, ticket, { kind: 'remove', who: c.node.ik })
      .then(
        () => '',
        (e: unknown) => String(e)
      )
    expect(refused).toContain("That is the ticket's opener")
    await a.servers.tickets.ticketDo(room, ticket, { kind: 'close' })
    await pump(clock, async () => !sees(c), 'closing shuts the opener out', 1_000)
    expect(channelOf(a.servers.sumOf(room), ticket)?.name).toBe('closed-ticket-0001')
    expect(await listed()).toEqual([[1, 'closed']])
    await a.servers.tickets.ticketDo(room, ticket, { kind: 'reopen' })
    await pump(clock, async () => sees(c), 'reopening lets them back', 1_000)
    expect(channelOf(a.servers.sumOf(room), ticket)?.name).toBe('ticket-0001')

    await a.servers.roles.assignRole(room, b.node.ik, helpers)
    await pump(
      clock,
      async () => canView(chanFactsOf(a.servers.sumOf(room)), b.node.ik, ticket),
      'staff see it',
      1_000
    )

    await clock.advance(30_000)
    await c.servers.press(room, target, 'tickets')
    await clock.advance(60_000)
    expect(tickets()).toHaveLength(1)
  }, 180_000)
})
