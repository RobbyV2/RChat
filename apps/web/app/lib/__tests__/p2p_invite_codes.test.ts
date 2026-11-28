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
    const listed = (await a.servers.codes(room)).find(x => x.by === a.node.ik)
    expect(listed).toMatchObject({ max: 1, ch, uses: 0 })
    await b.servers.redeem(text)
    await pump(clock, () => b.servers.myMembership(room) === 'join', 'Bob joined with it')
    await pump(clock, () => a.servers.myMembership(room) === 'join', 'Alice still here')
    await pump(
      clock,
      async () => (await a.servers.codes(room)).find(x => x.by === a.node.ik)?.uses === 1,
      'Alice counts the use'
    )
    expect(await refusal(c.servers.redeem(text))).toBe(REDEEM_TEXT.used)
  }, 120_000)

  test('a malformed landing or limit counts as none', () => {
    const odd = parseCode('rci1.' + Buffer.from('{"v":1}').toString('base64url'))
    expect(odd).toBeNull()
  })
})
