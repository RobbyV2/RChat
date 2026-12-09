import { afterEach, describe, expect, test } from 'bun:test'
import { REDEEM_TEXT, parseCode } from '../p2p/server/types'
import { loadPerms, wasmBuild } from './helpers/perms'
import { Hub, ManualClock, general, makeMember, pump, stopAll } from './p2p_server_net'

const refusal = (p: Promise<unknown>) =>
  p.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

describe('codes with a landing and a use limit', () => {
  afterEach(() => stopAll())

  test('a code says where it lands, and lets in as many people as it may', async () => {
    await loadPerms(wasmBuild)
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const room = await a.servers.create('Club')
    const ch = general(a, room)
    const text = await a.servers.issueCode(room, 60 * 60_000, '', { ch, max: 1 })
    expect(parseCode(text)).toMatchObject({ ch, chn: 'general' })
    const listed = (await a.servers.codes.codes(room)).find(x => x.by === a.node.ik)
    expect(listed).toMatchObject({ max: 1, ch, uses: 0 })
    await b.servers.codes.redeem(text)
    await pump(clock, () => b.servers.myMembership(room) === 'join', 'Bob joined with it')
    await pump(clock, () => a.servers.myMembership(room) === 'join', 'Alice still here')
    await pump(
      clock,
      async () => (await a.servers.codes.codes(room)).find(x => x.by === a.node.ik)?.uses === 1,
      'Alice counts the use'
    )
    expect(await refusal(c.servers.codes.redeem(text))).toBe(REDEEM_TEXT.used)
  }, 120_000)

  test('a paused room keeps its members and stops code, server link and contact invites', async () => {
    await loadPerms(wasmBuild)
    const hub = new Hub()
    const clock = new ManualClock()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const room = await a.servers.create('Club')
    await a.node.addContact(await c.node.myCard())
    await pump(clock, () => c.node.contact(a.node.ik)?.state === 'incoming', 'contact request')
    await c.node.accept(a.node.ik)
    await pump(clock, () => a.node.contact(c.node.ik)?.state === 'mutual', 'mutual contacts')
    await a.servers.emitter.setJoinMode(room, 'name')
    const link = a.servers.codes.linkText(room)
    await b.servers.codes.joinByLink(link)
    await pump(clock, () => b.servers.myMembership(room) === 'join', 'Bob joined')
    expect(await refusal(b.servers.emitter.setJoinsPause(room, { until: null }))).not.toBeNull()
    await a.servers.emitter.setJoinsPause(room, { until: null })
    const code = await a.servers.issueCode(room, 60 * 60_000)
    expect(await b.servers.codes.joinByLink(link)).toBe(room)
    expect(await refusal(c.servers.codes.redeem(code))).toBe(REDEEM_TEXT.paused)
    expect(await refusal(c.servers.codes.joinByLink(link))).toBe(REDEEM_TEXT.paused)
    expect(await refusal(a.servers.codes.invite(room, c.node.ik))).toBe(REDEEM_TEXT.paused)
    await a.servers.emitter.setJoinsPause(room, null)
    expect(a.servers.views.view(room)?.pause).toBeNull()
    const end = clock.now() + 6_000
    await a.servers.emitter.setJoinsPause(room, { until: end })
    expect(await refusal(c.servers.codes.redeem(code))).toBe(REDEEM_TEXT.paused)
    await clock.advance(6_000)
    let answer: string | null | undefined
    const retry = refusal(c.servers.codes.redeem(code)).then(value => {
      answer = value
    })
    await pump(clock, () => answer !== undefined, 'the retry answered', 100)
    await retry
    expect(answer).toBeNull()
    await pump(clock, () => c.servers.myMembership(room) === 'join', 'Carol joined after the pause')
  }, 120_000)

  test('a malformed landing or limit counts as none', () => {
    const odd = parseCode('rci1.' + Buffer.from('{"v":1}').toString('base64url'))
    expect(odd).toBeNull()
  })
})
