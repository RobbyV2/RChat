import { afterEach, describe, expect, test } from 'bun:test'
import { ops } from '../api/gen'
import { createP2pApp } from '../p2p/app/runtime'
import type { AclContent } from '../p2p/acl/rules'
import type { Carried } from '../p2p/acl_room'
import { emptySummary } from '../p2p/acl/summary'
import { b64u } from '../p2p/canonical'
import { actParts, effectHolds } from '../p2p/flows'
import {
  BATCH,
  QUEUE_MAX,
  batches,
  keepingOut,
  queued,
  startP2pOutHooks,
  unlisted,
} from '../p2p/out_hook_keeper'
import {
  OUT_HOOKS_PER_ROOM,
  keptOutHooks,
  outHookOf,
  validOutHook,
  type OutEvent,
} from '../p2p/out_hooks'
import { HOOKS_CANT_TEXT } from '../p2p/server/hooks'
import { CARRY_REGISTERS } from '../p2p/server/transfer'
import { RESIGN_ACL } from '../p2p/server/types'
import { Secret } from '../secret'
import { answerOp } from './helpers/api_stub'
import { loadAutomation } from './helpers/automation'
import { own } from './helpers/fixture'
import { peerServerView } from './helpers/server_view'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'
import { p2pAutomations } from '../automation_source'
import { loadPerms, wasmBuild } from './helpers/perms'
import { Hub, ManualClock } from './p2p_net'
import {
  deliver,
  general,
  joinWithCode,
  makeMember,
  pump,
  signed,
  stopAll,
  type Member,
} from './p2p_server_net'

afterEach(stopAll)

const WEBHOOKS = 536870912
const id16 = (fill: number) => b64u(new Uint8Array(16).fill(fill))
// A valid Ed25519 public key.
const KEY = 'PUAXw-hDiVqStwqnTRt-vJyYLM8uxJaMwM1V8Sr0Zgw'

const refusal = (run: Promise<unknown>) =>
  run.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

describe('the outgoing webhook record of a room', () => {
  test('a record names a webhook, its events and its keeper, or removes it', () => {
    const whole = { id: id16(1), name: 'Audit', events: ['message.created'], keeper: KEY }
    expect(validOutHook(whole)).toBe(true)
    expect(outHookOf(whole)).toEqual(whole)
    expect(outHookOf({ ...whole, later: 1, events: ['later.kind', 'member.left'] })).toEqual({
      ...whole,
      events: ['member.left'],
    })
    expect(outHookOf({ ...whole, gone: true })).toBeNull()
    expect(validOutHook({ id: id16(1), gone: true })).toBe(true)
    for (const bad of [
      { ...whole, id: 'short' },
      { ...whole, name: ' ' },
      { ...whole, keeper: 'someone' },
      { ...whole, events: [] },
      { ...whole, events: 'message.created' },
      { ...whole, events: [5] },
      { ...whole, gone: 'yes' },
      { ...whole, pad: 'x'.repeat(4096) },
    ])
      expect([bad, validOutHook(bad)]).toEqual([bad, false])
    expect(outHookOf(undefined)).toBeNull()
  })

  test('a room keeps 10 outgoing webhooks, the oldest first', () => {
    const write = (n: number) => ({
      id: `e${String(n).padStart(4, '0')}`,
      ts: n,
      c: { id: `h${n}` },
    })
    const kept = keptOutHooks(Array.from({ length: 30 }, (_, n) => write(n)))
    expect(kept.size).toBe(OUT_HOOKS_PER_ROOM)
    expect(kept.has('h0') && kept.has('h9') && !kept.has('h10')).toBe(true)
  })

  test('it is signed again after a lost device, named in the list of changes, and carried', () => {
    expect(RESIGN_ACL).toContain('hook_out')
    const c = { id: id16(1), name: 'Audit', events: ['message.created'], keeper: KEY }
    const s = { ...emptySummary(), hooksOut: { [c.id]: c as unknown as AclContent } }
    expect(effectHolds('hook_out', c, 'x', 'me', s, 0)).toBe(true)
    expect(effectHolds('hook_out', { ...c, name: 'Other' }, 'x', 'me', s, 0)).toBe(false)
    expect(effectHolds('hook_out', { id: id16(9), gone: true }, 'x', 'me', s, 0)).toBe(true)
    expect(actParts('hook_out')).toEqual({ act: 'Change an outgoing webhook' })
    const entry = CARRY_REGISTERS.find(r => r.type === 'hook_out')!
    const carried = { channels: {}, hooksOut: { [c.id]: { ...c, extra: 2 } } } as unknown as Carried
    expect(entry.keys(carried)).toEqual([c.id])
    expect(entry.content(carried, c.id, {})).toEqual({ ...c, extra: 2 })
    expect(entry.step(c.id)).toBe(`hook-out-${c.id}`)
  })

  test('a device hands events over only while the room names its identity as keeper', () => {
    const kept = { id: 4, ik: 'me', room: 'r', hook: 'h', enabled: true }
    const hook = { id: 'h', name: 'Audit', events: ['message.created'], keeper: 'me' }
    expect(keepingOut(kept, 'me', undefined)).toBe('wait')
    expect(keepingOut(kept, 'other', { me: 'join', outHooks: [hook] })).toBe('wait')
    expect(keepingOut(kept, 'me', { awaitingAcl: true, me: 'join', outHooks: [] })).toBe('wait')
    expect(keepingOut(kept, 'me', { me: 'join', outHooks: [hook] })).toBe('keep')
    expect(keepingOut(kept, 'me', { me: 'join', outHooks: [{ ...hook, keeper: 'x' }] })).toBe(
      'drop'
    )
    expect(keepingOut(kept, 'me', { me: 'join', outHooks: [] })).toBe('drop')
    expect(keepingOut(kept, 'me', { me: 'leave', outHooks: [hook] })).toBe('drop')
  })

  test('events wait for the room and its ACL, then go once to the enabled keeper', async () => {
    const clock = testClock()
    const account = testAccount('alice')
    account.api.setToken(Secret.of('session'))
    account.store.setState(s => ({
      settings: { ...s.settings, p2p: true, outgoing_webhooks: true },
    }))
    const app = own(createP2pApp(account, 'main'), a => a.dispose())
    const events = ['message.created']
    const hook = { id: 'h', name: 'Audit', events, keeper: KEY }
    const kept = {
      id: 1,
      ik: KEY,
      room: 'r',
      hook: hook.id,
      enabled: true,
      events,
      url: 'https://example.test',
      disabled_at: null,
      disabled_reason: null,
      failures: 0,
      created_at: 0,
    }
    answerOp(account.api, ops.list_out_hooks, () => ({
      available: true,
      webhooks: [{ ...kept, id: 2, ik: 'other' }, kept],
    }))
    const sent: string[] = []
    answerOp(account.api, ops.push_out_events, ({ path, body }) => {
      sent.push(...body.events.map(e => `${path.id}:${e.id}`))
      return { queued: body.events.length }
    })
    app.useP2p.setState({ me: KEY })
    own(startP2pOutHooks(account, app), stop => stop())
    app.p2pHost.roomEvents('r', [{ id: 'first', type: events[0] }])
    await clock.pass(1_000)
    app.useP2p.setState({ servers: { r: peerServerView('r', KEY, { awaitingAcl: true }) } })
    app.p2pHost.roomEvents('r', [{ id: 'second', type: events[0] }])
    await clock.pass(3_000)
    expect(sent).toEqual([])
    app.useP2p.setState({ servers: { r: peerServerView('r', KEY, { outHooks: [hook] }) } })
    await clock.pass(30_000)
    expect(sent).toEqual(['1:first', '1:second'])
  })

  test('a webhook the room names and the list lacks means the list is read again', () => {
    const hook = { id: 'h', name: 'Audit', events: ['message.created'], keeper: 'me' }
    const kept = { id: 4, ik: 'me', room: 'r', hook: 'h', enabled: true }
    expect(unlisted([], 'me', 'r', [hook])).toBe(true)
    expect(unlisted([kept], 'me', 'r', [hook])).toBe(false)
    expect(unlisted([{ ...kept, room: 'other' }], 'me', 'r', [hook])).toBe(true)
    expect(unlisted([{ ...kept, hook: 'g' }], 'me', 'r', [hook])).toBe(true)
    expect(unlisted([], 'me', 'r', [{ ...hook, keeper: 'x' }])).toBe(false)
    expect(unlisted([], 'me', 'r', [])).toBe(false)
  })

  test('waiting events go in calls of 50, only the kinds a webhook sends, the newest kept', () => {
    const ev = (n: number, type = 'message.created'): OutEvent => ({ id: `e${n}`, type })
    const queue = [...Array.from({ length: 120 }, (_, n) => ev(n)), ev(500, 'member.left')]
    const parts = batches(queue, ['message.created'])
    expect(parts.map(p => p.length)).toEqual([BATCH, BATCH, 20])
    expect(batches(queue, ['member.left'])).toEqual([[ev(500, 'member.left')]])
    expect(batches(queue, [])).toEqual([])
    const full = queued(
      Array.from({ length: QUEUE_MAX }, (_, n) => ev(n)),
      [ev(9000)]
    )
    expect(full.length).toBe(QUEUE_MAX)
    expect([full[0].id, full.at(-1)!.id]).toEqual(['e1', 'e9000'])
  })
})

const world = async () => {
  await loadPerms(wasmBuild)
  const clock = new ManualClock()
  const hub = new Hub()
  const heard = new Map<string, OutEvent[]>()
  const ears = (name: string) => ({
    servers: {
      roomEvents: (_room: string, events: OutEvent[]) =>
        void heard.set(name, [...(heard.get(name) ?? []), ...events]),
    },
  })
  const a = await makeMember(hub, 'Alice', clock, ears('a'))
  const b = await makeMember(hub, 'Bob', clock, ears('b'))
  const c = await makeMember(hub, 'Cora', clock, ears('c'))
  const room = await a.servers.create('Ops')
  await joinWithCode(clock, a, room, b)
  await joinWithCode(clock, a, room, c)
  const ch = general(a, room)
  const rows = async (m: Member) => (await m.servers.loadChannel(room, ch)).messages
  const hooksOf = (m: Member) => m.servers.views.view(room)?.outHooks ?? []
  const told = (name: string) => heard.get(name) ?? []
  const hears = (name: string, type: string, what: string) =>
    pump(clock, () => told(name).some(e => e.type === type), what)
  return { clock, a, b, c, room, ch, rows, hooksOf, told, hears }
}

describe('outgoing webhooks between devices', () => {
  test('automation events go to the selected keeper, and only to the selected webhook', async () => {
    await loadAutomation()
    const { clock, a, b, room, ch, told, hears } = await world()
    const events = ['automation.action']
    const hook = await a.servers.outHooks.createOutHook(room, { name: 'Automation', events })
    const other = await a.servers.outHooks.createOutHook(room, { name: 'Other', events })
    const made = await p2pAutomations(a.servers, room).create({
      name: 'Share trigger',
      trigger: { type: 'message_sent' },
      actions: [{ aid: 'w', type: 'webhook_out', hook }],
    })
    if (!('ok' in made)) throw new Error(JSON.stringify(made))
    const id = await b.servers.messages.send(room, { ch, body: 'A private message' })
    await hears('a', 'automation.action', 'the keeper sees the trigger')
    const queue = told('a')
    expect(queue).toHaveLength(1)
    expect(queue[0]).toMatchObject({
      type: 'automation.action',
      trigger: 'message_sent',
      automation_id: made.ok.id,
      destination: hook,
      message_id: id,
      channel_id: ch,
    })
    expect(queue[0].message).toBeUndefined()
    expect(batches(queue, events, other)).toEqual([])
    expect(batches(queue, events, hook)).toEqual([queue])
    expect(told('b')).toEqual([])
    await a.servers.messages.send(room, { ch, body: 'From the keeper' })
    await pump(clock, () => told('a').length === 2, 'also the keeper’s own message')
    expect(told('a')[1].id).not.toBe(queue[0].id)
  }, 180_000)

  test('only who manages webhooks writes the record; the keeper hears what it sends', async () => {
    const { clock, a, b, c, room, ch, rows, hooksOf, told, hears } = await world()
    const events = ['message.created', 'message.updated', 'message.deleted', 'reaction.added']
    expect(await refusal(b.servers.outHooks.createOutHook(room, { name: 'Audit', events }))).toBe(
      HOOKS_CANT_TEXT
    )
    expect(
      await refusal(a.servers.outHooks.createOutHook(room, { name: 'Audit', events: [] }))
    ).not.toBeNull()
    const id = await a.servers.outHooks.createOutHook(room, { name: 'Audit', events })
    await pump(clock, () => hooksOf(b).length === 1 && hooksOf(c).length === 1, 'all read it')
    expect(hooksOf(b)[0]).toEqual({ id, name: 'Audit', events, keeper: a.node.ik })

    await clock.advance(10)
    const own = await a.servers.messages.send(room, { ch, body: 'from the keeper' })
    await clock.advance(10)
    const theirs = await b.servers.messages.send(room, { ch, body: 'fuck from Bob' })
    await pump(
      clock,
      () => told('a').filter(e => e.type === 'message.created').length === 2,
      'both'
    )
    const made = told('a').filter(e => e.type === 'message.created')
    expect(made.map(e => [e.id, e.message?.content, e.message?.author.username])).toEqual([
      [own, 'from the keeper', a.node.ik],
      [theirs, 'fuck from Bob', b.node.ik],
    ])
    expect(made[1].message).toMatchObject({ id: theirs, channel_id: ch, thread_root_id: null })
    expect(made[1].message?.author.display_name).toBe('Bob')

    await clock.advance(10)
    await b.servers.messages.edit(room, theirs, 'edited by Bob')
    await hears('a', 'message.updated', 'the edit')
    const edit = told('a').find(e => e.type === 'message.updated')!
    expect([edit.message?.id, edit.message?.content]).toEqual([theirs, 'edited by Bob'])
    expect(edit.message?.edited_at).not.toBeNull()

    await clock.advance(10)
    await c.servers.messages.react(room, theirs, '👍', true)
    await hears('a', 'reaction.added', 'the reaction')
    const reaction = told('a').find(e => e.type === 'reaction.added')!
    expect(reaction).toMatchObject({ message_id: theirs, channel_id: ch, emoji: '👍', count: 1 })
    expect(reaction.user?.username).toBe(c.node.ik)
    await clock.advance(10)
    await c.servers.messages.react(room, theirs, '👍', false)

    await clock.advance(10)
    await b.servers.messages.redact(room, theirs)
    await hears('a', 'message.deleted', 'the removal')
    expect(told('a').find(e => e.type === 'message.deleted')).toMatchObject({
      channel_id: ch,
      ids: [theirs],
    })
    expect(told('a').some(e => e.type === 'reaction.removed')).toBe(false)
    expect([told('b'), told('c')]).toEqual([[], []])
    expect((await rows(a)).some(x => x.body === 'from the keeper')).toBe(true)

    // A record from someone who may not write it is admitted, read by nobody, and costs nothing.
    const forged = await signed(c, room, 'hook_out', {
      id,
      name: 'Mine',
      events,
      keeper: c.node.ik,
    })
    expect(await deliver(a, room, forged.wire, clock.now())).toBe('new')
    expect(hooksOf(a)[0].keeper).toBe(a.node.ik)
    for (const l of a.servers.sync.linksOf(room)) expect(l.session.strikes).toBe(0)

    await a.servers.outHooks.changeOutHook(room, id, { name: 'Log', events: ['member.left'] })
    await pump(clock, () => hooksOf(b)[0]?.name === 'Log', 'renamed')
    const before = told('a').length
    await clock.advance(10)
    await b.servers.messages.send(room, { ch, body: 'not sent on' })
    await pump(clock, async () => (await rows(a)).some(x => x.body === 'not sent on'), 'arrived')
    expect(told('a').length).toBe(before)
    await a.servers.outHooks.changeOutHook(room, id, { remove: true })
    await pump(clock, () => hooksOf(b).length === 0, 'removed')
  }, 180_000)

  test('a keeper who loses the right hands nothing over; a takeover moves the webhook', async () => {
    const { clock, a, b, c, room, ch, rows, hooksOf, told, hears } = await world()
    const role = await a.servers.roles.createRole(room, {
      name: 'Hooks',
      color: null,
      bits: WEBHOOKS,
    })
    await a.servers.roles.assignRole(room, c.node.ik, role)
    await pump(
      clock,
      () => c.servers.views.view(room)?.hooksManaged === true,
      'Cora manages webhooks'
    )
    const id = await c.servers.outHooks.createOutHook(room, {
      name: 'Audit',
      events: ['message.created'],
    })
    await pump(clock, () => hooksOf(a).length === 1 && hooksOf(b).length === 1, 'all read it')
    await clock.advance(10)
    await b.servers.messages.send(room, { ch, body: 'first' })
    await hears('c', 'message.created', 'Cora hears it')

    await a.servers.roles.revokeRole(room, c.node.ik, role)
    await pump(
      clock,
      () => c.servers.views.view(room)?.hooksManaged === false,
      'Cora lost the right'
    )
    const heardBefore = told('c').length
    await clock.advance(10)
    await b.servers.messages.send(room, { ch, body: 'second' })
    await pump(clock, async () => (await rows(c)).some(x => x.body === 'second'), 'arrived')
    expect(told('c').length).toBe(heardBefore)
    expect(await refusal(c.servers.outHooks.changeOutHook(room, id, { remove: true }))).toBe(
      HOOKS_CANT_TEXT
    )

    await a.servers.outHooks.changeOutHook(room, id, { takeOver: true })
    await pump(clock, () => hooksOf(c)[0]?.keeper === a.node.ik, 'Alice keeps it now')
    const kept = { id: 1, ik: c.node.ik, room, hook: id, enabled: true }
    expect(keepingOut(kept, c.node.ik, c.servers.views.view(room))).toBe('drop')
    expect(keepingOut({ ...kept, ik: a.node.ik }, a.node.ik, a.servers.views.view(room))).toBe(
      'keep'
    )
    await clock.advance(10)
    await b.servers.messages.send(room, { ch, body: 'third' })
    await hears('a', 'message.created', 'the new keeper hears it')
    expect(told('a').map(e => e.message?.content)).toEqual(['third'])
    expect(told('c').length).toBe(heardBefore)
  }, 180_000)
})
