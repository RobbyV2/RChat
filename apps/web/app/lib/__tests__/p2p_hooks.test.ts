import { afterEach, describe, expect, test } from 'bun:test'
import { ops } from '../api/gen'
import { memberPostsRefusal } from '../channel_follows'
import { RULES_POLLS, SERVER, hookManagerBits, type AclContent } from '../p2p/acl/rules'
import type { Carried } from '../p2p/acl_room'
import { emptySummary } from '../p2p/acl/summary'
import { createP2pApp } from '../p2p/app/runtime'
import { checkContent } from '../p2p/content'
import { actParts, effectHolds } from '../p2p/flows'
import { keeping, startP2pHooks } from '../p2p/hook_keeper'
import {
  HOOKS_PER_CHANNEL,
  HOOKS_PER_ROOM,
  hookOf,
  keptHooks,
  postMark,
  validHook,
} from '../p2p/hooks'
import { b64u } from '../p2p/canonical'
import { HOOKS_CANT_TEXT } from '../p2p/server/hooks'
import { CARRY_REGISTERS } from '../p2p/server/transfer'
import {
  RESIGN_ACL,
  RetryableServerError,
  ServerError,
  ServerStorageFull,
  SlowModeError,
} from '../p2p/server/types'
import { asMessage } from '../p2p/shown_message'
import { Secret } from '../secret'
import { isWebhookMessage } from '../webhooks'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { loadPerms, wasmBuild } from './helpers/perms'
import { peerServerView } from './helpers/server_view'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'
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
const id8 = (fill: number) => b64u(new Uint8Array(8).fill(fill))
// A valid Ed25519 public key.
const KEY = 'PUAXw-hDiVqStwqnTRt-vJyYLM8uxJaMwM1V8Sr0Zgw'

const refusal = (run: Promise<unknown>) =>
  run.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

describe('the webhook record of a room', () => {
  test('a record names a webhook, its channel and its keeper, or removes it', () => {
    const whole = { id: id16(1), ch: id8(1), name: 'Deploys', keeper: KEY }
    expect(validHook(whole)).toBe(true)
    expect(hookOf(whole)).toEqual(whole)
    expect(hookOf({ ...whole, av: '#5c6bc0', later: 1 })).toEqual({ ...whole, av: '#5c6bc0' })
    expect(hookOf({ ...whole, gone: true })).toBeNull()
    expect(validHook({ id: id16(1), ch: id8(1), gone: true })).toBe(true)
    for (const bad of [
      { ...whole, id: 'short' },
      { ...whole, ch: 'c0' },
      { ...whole, name: ' ' },
      { ...whole, name: 'n'.repeat(81) },
      { ...whole, keeper: 'someone' },
      { ...whole, av: 'red' },
      { ...whole, gone: 'yes' },
      { ...whole, pad: 'x'.repeat(4096) },
    ])
      expect([bad, validHook(bad)]).toEqual([bad, false])
    expect(hookOf(undefined)).toBeNull()
  })

  test('a channel keeps 15 webhooks and a room 100, the oldest first', () => {
    const write = (n: number, ch: string) => ({
      id: `e${String(n).padStart(4, '0')}`,
      ts: n,
      c: { id: `h${n}`, ch },
    })
    const one = keptHooks(Array.from({ length: 20 }, (_, n) => write(n, 'a')))
    expect(one.size).toBe(HOOKS_PER_CHANNEL)
    expect(one.has('h0') && one.has('h14') && !one.has('h15')).toBe(true)
    const many = keptHooks(Array.from({ length: 300 }, (_, n) => write(n, `c${n % 20}`)))
    expect(many.size).toBe(HOOKS_PER_ROOM)
  })

  test('a message marks the post it carries with the webhook and the post id', () => {
    expect(postMark({ hook: id16(2), hp: '41' })).toEqual({ hook: id16(2), hp: '41' })
    for (const bad of [
      null,
      {},
      { hook: id16(2) },
      { hook: 'x', hp: '1' },
      { hook: id16(2), hp: 5 },
      { hook: id16(2), hp: '' },
      { hook: id16(2), hp: '1'.repeat(25) },
    ])
      expect(postMark(bad as Record<string, unknown> | null)).toBeNull()
    expect(checkContent('msg', { body: 'hi', ch: id8(1), hook: id16(2), hp: '41', emb: [] })).toBe(
      true
    )
  })

  test('Manage server stands in for Manage webhooks until the next rules', () => {
    expect(hookManagerBits(5)).toBe(SERVER | WEBHOOKS)
    expect(hookManagerBits(RULES_POLLS)).toBe(WEBHOOKS)
  })

  test('it is signed again after a lost device, named in the list of changes, and carried', () => {
    expect(RESIGN_ACL).toContain('hook')
    const c = { id: id16(1), ch: id8(1), name: 'Deploys', keeper: KEY }
    const s = { ...emptySummary(), hooks: { [c.id]: c as unknown as AclContent } }
    expect(effectHolds('hook', c, 'x', 'me', s, 0)).toBe(true)
    expect(effectHolds('hook', { ...c, name: 'Other' }, 'x', 'me', s, 0)).toBe(false)
    expect(effectHolds('hook', { id: id16(9), ch: id8(1), gone: true }, 'x', 'me', s, 0)).toBe(true)
    expect(actParts('hook')).toEqual({ act: 'Change a webhook' })
    const entry = CARRY_REGISTERS.find(r => r.type === 'hook')!
    const carried = {
      channels: { [c.ch]: { name: 'general' } },
      hooks: { [c.id]: { ...c, extra: 2 }, [id16(3)]: { ...c, id: id16(3), ch: id8(9) } },
    } as unknown as Carried
    expect(entry.keys(carried)).toEqual([c.id])
    expect(entry.content(carried, c.id, {})).toEqual({ ...c, extra: 2 })
    expect(entry.step(c.id)).toBe(`hook-${c.id}`)
  })

  test('a device keeps signing only while the room names its identity as keeper', () => {
    const kept = { id: 4, ik: 'me', room: 'r', hook: 'h', pending: 1 }
    const hook = { id: 'h', name: 'Deploys', ch: 'c', keeper: 'me' }
    expect(keeping(kept, 'me', undefined)).toBe('wait')
    expect(keeping(kept, 'other', { me: 'join', hooks: [hook] })).toBe('wait')
    expect(keeping(kept, 'me', { awaitingAcl: true, me: 'join', hooks: [] })).toBe('wait')
    expect(keeping(kept, 'me', { me: 'join', hooks: [hook] })).toBe('keep')
    expect(keeping(kept, 'me', { me: 'join', hooks: [{ ...hook, keeper: 'them' }] })).toBe('drop')
    expect(keeping(kept, 'me', { me: 'join', hooks: [] })).toBe('drop')
    expect(keeping(kept, 'me', { me: 'leave', hooks: [hook] })).toBe('drop')
  })

  test('a signing interruption leaves the post and its successors queued in order', async () => {
    const clock = testClock()
    const account = testAccount('alice')
    account.api.setToken(Secret.of('session'))
    account.store.setState(s => ({
      settings: { ...s.settings, p2p: true, incoming_webhooks: true },
    }))
    const app = own(createP2pApp(account, 'main'), a => a.dispose())
    const hook = { id: 'h', name: 'Deploys', ch: 'c', keeper: KEY }
    app.useP2p.setState({ me: KEY, servers: { r: peerServerView('r', KEY, { hooks: [hook] }) } })
    const acked: number[] = []
    const attempts: string[] = []
    const pending = () => [1, 2, 3, 4, 5].filter(id => !acked.includes(id))
    answerOp(account.api, ops.list_hooks, () => [
      {
        id: 1,
        ik: KEY,
        room: 'r',
        hook: 'h',
        created_at: 0,
        last_used_at: null,
        pending: pending().length,
      },
    ])
    answerOp(account.api, ops.list_posts, () =>
      pending().map(id => ({ id, created_at: 0, body: { content: 'Build ' + id } }))
    )
    answerOp(account.api, ops.ack_posts, ({ body }) => {
      acked.push(...body.ids)
      return { ok: true }
    })
    const failures = [
      new DOMException('Read interrupted', 'AbortError'),
      new ServerStorageFull('No space'),
      new SlowModeError(5_000),
      new RetryableServerError('Still syncing'),
    ]
    app.p2pServer.signHookPost = async (_, __, { hp }) => {
      attempts.push(hp)
      if (hp === '1') return 'held'
      if (hp === '2' && failures.length) throw failures.shift()
      if (hp === '3') throw new ServerError('Cannot send')
      if (hp === '4') throw memberPostsRefusal()
      return 'signed'
    }
    own(startP2pHooks(account, app), stop => stop())
    const expected = ['1']
    const delays = failures.map((_, i) => (i ? 300_000 : 3_000))
    for (const delay of delays) {
      await clock.pass(delay)
      expected.push('2')
      expect(attempts).toEqual(expected)
      expect(acked).toEqual([1])
    }
    await clock.pass(300_000)
    expect(attempts).toEqual([...expected, '2', '3', '4', '5'])
    expect(acked).toEqual([1, 2, 3, 4, 5])
  })
})

const world = async () => {
  await loadPerms(wasmBuild)
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const c = await makeMember(hub, 'Cora', clock)
  const room = await a.servers.create('Ops')
  await joinWithCode(clock, a, room, b)
  await joinWithCode(clock, a, room, c)
  const ch = general(a, room)
  const rows = async (m: Member) => (await m.servers.loadChannel(room, ch)).messages
  const sees = (m: Member, body: string, what: string) =>
    pump(clock, async () => (await rows(m)).some(x => x.body === body), what)
  const hooksOf = (m: Member) => m.servers.views.view(room)?.hooks ?? []
  return { clock, a, b, c, room, ch, rows, sees, hooksOf }
}

describe('webhooks between devices', () => {
  test('only who manages webhooks writes the record; a post shows as the webhook once', async () => {
    const { clock, a, b, c, room, ch, rows, sees, hooksOf } = await world()
    expect(await refusal(b.servers.hooks.createHook(room, { name: 'Deploys', ch }))).toBe(
      HOOKS_CANT_TEXT
    )
    expect(await refusal(a.servers.hooks.createHook(room, { name: ' ', ch }))).not.toBeNull()
    const id = await a.servers.hooks.createHook(room, { name: 'Deploys', ch, av: '#5c6bc0' })
    await pump(clock, () => hooksOf(b).length === 1 && hooksOf(c).length === 1, 'all read it')
    expect(hooksOf(b)[0]).toEqual({ id, name: 'Deploys', av: '#5c6bc0', ch, keeper: a.node.ik })
    expect(a.servers.views.view(room)?.hooksManaged).toBe(true)
    expect(b.servers.views.view(room)?.hooksManaged).toBe(false)

    // A record from someone who may not write it is admitted, read by nobody, and costs nothing.
    const forged = await signed(c, room, 'hook', { id, ch, name: 'Mine', keeper: c.node.ik })
    expect(await deliver(a, room, forged.wire, clock.now())).toBe('new')
    expect(hooksOf(a)[0].name).toBe('Deploys')
    for (const l of a.servers.sync.linksOf(room)) expect(l.session.strikes).toBe(0)

    const sign = () =>
      a.servers.hooks.signPost(room, id, { hp: '1', body: 'Build passed', emb: [] })
    await a.node.markExported()
    const paused = await sign().catch((e: unknown) => e)
    expect(paused instanceof RetryableServerError).toBe(true)
    await a.node.resumeSending()
    expect(await sign()).toBe('signed')
    expect(await sign()).toBe('held')
    expect(await b.servers.hooks.signPost(room, id, { hp: '2', body: 'x', emb: [] })).toBe(
      'not_keeper'
    )
    await sees(b, 'Build passed', 'Bob has the post')
    const post = (await rows(b)).find(x => x.body === 'Build passed')!
    expect(post.hook).toEqual({ id, name: 'Deploys', av: '#5c6bc0', ch, keeper: a.node.ik })
    expect(post.mentions).toEqual([])
    const shown = asMessage(
      post,
      1,
      0,
      ik => ({
        username: ik,
        display_name: ik,
        avatar_kind: 'identicon',
        avatar_color: null,
        avatar_image: null,
      }),
      b.node.ik
    )
    expect(shown.author.display_name).toBe('Deploys')
    expect(shown.author.username).toBe(`@webhook:${id}`)
    expect(shown.author.avatar_color).toBe('#5c6bc0')
    expect(isWebhookMessage(shown)).toBe(true)

    // Another device of the keeper signed the same post: it shows once.
    await clock.advance(10)
    await a.servers.messages.send(room, { ch, body: 'Build passed', post: { hook: id, hp: '1' } })
    await clock.advance(10)
    await a.servers.messages.send(room, { ch, body: 'after' })
    await sees(b, 'after', 'Bob caught up')
    for (const m of [a, b])
      expect((await rows(m)).filter(x => x.body === 'Build passed').length).toBe(1)

    // Someone who is not the keeper names the webhook: their message is their own.
    await b.servers.messages.send(room, { ch, body: 'not a webhook', post: { hook: id, hp: '7' } })
    await sees(a, 'not a webhook', 'Alice has it')
    const own = (await rows(a)).find(x => x.body === 'not a webhook')!
    expect(own.hook).toBeUndefined()
    expect(own.sender).toBe(b.node.ik)

    // A post never pings by name or by group.
    await clock.advance(10)
    await a.servers.hooks.signPost(room, id, { hp: '3', body: '@everyone @Bob look', emb: [] })
    await sees(b, '@everyone @Bob look', 'Bob has the loud post')
    const loud = (await rows(b)).find(x => x.body === '@everyone @Bob look')!
    expect([loud.mentions, loud.everyone]).toEqual([[], false])

    await a.servers.hooks.changeHook(room, id, { name: 'Builds', ch })
    await pump(clock, () => hooksOf(b)[0]?.name === 'Builds', 'renamed')
    expect(hooksOf(b)[0].av).toBeUndefined()
    await a.servers.hooks.changeHook(room, id, { remove: true })
    await pump(clock, () => hooksOf(b).length === 0, 'removed')
    expect(await a.servers.hooks.signPost(room, id, { hp: '4', body: 'x', emb: [] })).toBe(
      'not_keeper'
    )
    // What it posted before stays under its name.
    expect((await rows(b)).find(x => x.body === 'Build passed')?.hook?.name).toBe('Deploys')
  }, 180_000)

  test('a keeper who loses the right posts as themselves; a takeover moves the webhook', async () => {
    const { clock, a, b, c, room, ch, rows, sees, hooksOf } = await world()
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
    const id = await c.servers.hooks.createHook(room, { name: 'Alerts', ch })
    await pump(clock, () => hooksOf(a).length === 1 && hooksOf(b).length === 1, 'all read it')
    expect(hooksOf(a)[0].keeper).toBe(c.node.ik)
    await c.servers.hooks.signPost(room, id, { hp: '1', body: 'disk full', emb: [] })
    await sees(b, 'disk full', 'Bob has the alert')

    await a.servers.roles.revokeRole(room, c.node.ik, role)
    await pump(
      clock,
      () => c.servers.views.view(room)?.hooksManaged === false,
      'Cora lost the right'
    )
    expect(await c.servers.hooks.signPost(room, id, { hp: '2', body: 'x', emb: [] })).toBe(
      'not_keeper'
    )
    await clock.advance(10)
    await c.servers.messages.send(room, { ch, body: 'late alert', post: { hook: id, hp: '2' } })
    await sees(b, 'late alert', 'Bob has the late message')
    const seen = await rows(b)
    expect(seen.find(x => x.body === 'late alert')?.hook).toBeUndefined()
    expect(seen.find(x => x.body === 'disk full')?.hook?.name).toBe('Alerts')
    expect(await refusal(c.servers.hooks.changeHook(room, id, { remove: true }))).toBe(
      HOOKS_CANT_TEXT
    )

    await a.servers.hooks.changeHook(room, id, { takeOver: true })
    await pump(clock, () => hooksOf(c)[0]?.keeper === a.node.ik, 'Alice keeps it now')
    const kept = { id: 1, ik: c.node.ik, room, hook: id, pending: 0 }
    expect(keeping(kept, c.node.ik, c.servers.views.view(room))).toBe('drop')
    expect(keeping({ ...kept, ik: a.node.ik }, a.node.ik, a.servers.views.view(room))).toBe('keep')
    await clock.advance(10)
    expect(await a.servers.hooks.signPost(room, id, { hp: '9', body: 'recovered', emb: [] })).toBe(
      'signed'
    )
    await sees(b, 'recovered', 'Bob has the new keeper post')
    expect((await rows(b)).find(x => x.body === 'recovered')?.hook?.keeper).toBe(a.node.ik)
  }, 180_000)
})
