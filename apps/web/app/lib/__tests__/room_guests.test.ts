import { afterEach, describe, expect, test } from 'bun:test'
import type { AclContent } from '../p2p/acl/rules'
import type { Carried } from '../p2p/acl_room'
import { emptySummary } from '../p2p/acl/summary'
import { startBridge } from '../p2p/bridge/bridge'
import type { VisitPost } from '../p2p/bridge/visits'
import { actParts, effectHolds } from '../p2p/flows'
import {
  GUEST_MODS_KEPT,
  GUEST_PAUSE_MS,
  guestModOf,
  guestPausedUntil,
  isGuestId,
  keptGuestMods,
  pausedGuests,
  validGuestMod,
} from '../p2p/guest_mod'
import { CARRY_REGISTERS } from '../p2p/server/transfer'
import { RESIGN_ACL } from '../p2p/server/types'
import { P } from '../p2p/state'
import { FakeRelay } from './bridge_relay'
import { own } from './helpers/fixture'
import {
  deliver,
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  signed,
  stopAll,
  type Member,
} from './p2p_server_net'

afterEach(stopAll)

const G = '0123456789abcdef'
const H = 'fedcba9876543210'

const refusal = (run: Promise<unknown>) =>
  run.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

describe('the guest moderation record of a room', () => {
  test('a record names a guest and until when it is paused, kept out of voice or muted', () => {
    const whole = { g: G, chat_until: 5, voice_until: 6, muted_until: 7, reason: 'spam' }
    expect(validGuestMod(whole)).toBe(true)
    expect(guestModOf({ ...whole, later: 1 })).toEqual(whole)
    expect(guestModOf({ g: G })).toEqual({ g: G })
    for (const bad of [
      { ...whole, g: 'ABCDEF0123456789' },
      { ...whole, g: '0123' },
      { ...whole, chat_until: -1 },
      { ...whole, voice_until: 1.5 },
      { ...whole, muted_until: '5' },
      { ...whole, reason: 'x'.repeat(301) },
      { ...whole, pad: 'x'.repeat(4096) },
    ])
      expect([bad, validGuestMod(bad)]).toEqual([bad, false])
    expect(isGuestId(G)).toBe(true)
    expect(isGuestId(`@guest:${G}`)).toBe(false)
  })

  test('the newest records are kept, and a pause lasts until its time', () => {
    const write = (n: number) => ({
      id: `e${String(n).padStart(4, '0')}`,
      ts: n,
      c: { g: n.toString(16).padStart(16, '0') },
    })
    const kept = keptGuestMods(Array.from({ length: GUEST_MODS_KEPT + 20 }, (_, n) => write(n)))
    expect(kept.size).toBe(GUEST_MODS_KEPT)
    expect(kept.has((0).toString(16).padStart(16, '0'))).toBe(false)
    const mods = { [G]: { g: G, chat_until: 1000 }, [H]: { g: H, voice_until: 5000 } }
    expect(guestPausedUntil(mods, G, 999)).toBe(1000)
    expect(guestPausedUntil(mods, G, 1000)).toBe(0)
    expect(guestPausedUntil(mods, H, 0)).toBe(0)
    expect(pausedGuests(mods, 10)).toEqual([{ g: G, until: 1000 }])
  })

  test('it is signed again after a lost device, named in the list of changes, and carried', () => {
    expect(RESIGN_ACL).toContain('guest_mod')
    const c = { g: G, chat_until: 5 }
    const s = { ...emptySummary(), guestMods: { [G]: c as unknown as AclContent } }
    expect(effectHolds('guest_mod', c, 'x', 'me', s, 0)).toBe(true)
    expect(effectHolds('guest_mod', { ...c, chat_until: 6 }, 'x', 'me', s, 0)).toBe(false)
    expect(actParts('guest_mod')).toEqual({ act: 'Moderate a guest' })
    const entry = CARRY_REGISTERS.find(r => r.type === 'guest_mod')!
    const carried = { channels: {}, guestMods: { [G]: { ...c, extra: 2 } } } as unknown as Carried
    expect(entry.keys(carried)).toEqual([G])
    expect(entry.content(carried, G, {})).toEqual({ ...c, extra: 2 })
    expect(entry.step(G)).toBe(`guest-mod-${G}`)
  })
})

let seq = 0

// A room published through a bridge on an in-memory relay, which lets visitors read and guests
// send, with the owner and a member without roles.
const world = async () => {
  const hub = new Hub()
  const clock = new ManualClock()
  const relay = new FakeRelay()
  const member = (name: string) =>
    makeMember(hub, name, clock, { node: { transport: relay.member(hub.transport()) } })
  const bridge = own(
    await startBridge({ open: relay.open, clock, db: `guests-${seq++}-${Math.random()}` }),
    b => b.stop()
  )
  await pump(clock, () => relay.hello !== null && relay.rooms !== null, 'the bridge said hello', 50)
  const owner = await member('Owner')
  const room = await owner.servers.create('Book club')
  await pump(clock, () => owner.servers.myMembership(room) === 'join', 'the room exists', 50)
  const me = bridge.parts.node.ik
  await owner.servers.emitter.setVisitors(room, { publish: me })
  let reply: Record<string, unknown> | null = null
  void relay.join(await owner.servers.issueCode(room, 3_600_000)).then(r => {
    reply = r
  })
  await pump(clock, () => reply !== null, 'the bridge answered', 1_000, 60_000)
  await bridge.rooms.settled()
  await owner.servers.emitter.setVisitors(room, { read: true, chat: true })
  await pump(clock, () => relay.rooms?.[0]?.chat === true, 'guest text is reported')
  const ann = await member('Ann')
  await joinWithCode(clock, owner, room, ann)
  const ch = general(owner, room)
  const post = async (body: string, g = G, at = ch) => {
    let got: { data: unknown } | null = null
    void relay.ask('post', room, { ch: at, body, g }).then(data => {
      got = { data }
    })
    await pump(clock, () => got !== null, 'the bridge answered the post', 50)
    return (got as unknown as { data: VisitPost | null }).data
  }
  const rows = async (m: Member) => (await m.servers.loadChannel(room, ch)).messages
  return { clock, relay, bridge, owner, ann, room, ch, me, post, rows }
}

describe('guests posting through the bridge', () => {
  test('a guest posts under the bridge, shown as the guest, at the pace of slow mode each', async () => {
    const { clock, owner, ann, room, ch, me, post, rows } = await world()
    const sent = await post('hello from outside, damn')
    expect(sent && 'message' in sent && sent.message.author).toEqual({
      id: `guest:${G}`,
      name: 'Guest 0123',
      hook: false,
      guest: true,
    })
    expect(sent && 'message' in sent && sent.message.content).toBe('hello from outside, damn')
    await pump(clock, async () => (await rows(ann)).some(m => m.guest === G), 'Ann sees the guest')
    const seen = (await rows(ann)).find(m => m.guest === G)!
    expect([seen.sender, seen.body]).toEqual([me, 'hello from outside, damn'])

    await owner.servers.emitter.editChannel(room, ch, { slow: 60 })
    await pump(clock, () => owner.servers.views.view(room)?.channels[0]?.slow === 60, 'slow mode')
    await clock.advance(61_000)
    expect(await post('one', G)).toMatchObject({ message: { content: 'one' } })
    expect(await post('two', H)).toMatchObject({ message: { content: 'two' } })
    const slow = await post('three', G)
    expect(slow && 'refused' in slow && slow.refused).toBe('slow')
    await pump(
      clock,
      async () => (await rows(ann)).filter(m => m.guest).length === 3,
      'both guests show, each at its own pace'
    )
  }, 180_000)

  test('a member pauses a guest; the bridge refuses them and tells the instance', async () => {
    const { clock, relay, owner, ann, room, post } = await world()
    expect(await refusal(ann.servers.guestMods.pauseGuest(room, G))).toBe(
      'Needs the Timeout members permission'
    )
    const pausedAt = clock.now()
    await owner.servers.guestMods.pauseGuest(room, G)
    await pump(
      clock,
      () => relay.said.some(m => m.op === 'paused' && JSON.stringify(m.guests).includes(G)),
      'the pause is reported'
    )
    const told = relay.said.filter(m => m.op === 'paused').at(-1) as {
      guests: { g: string; until: number }[]
    }
    expect(told.guests[0].until).toBeGreaterThanOrEqual(
      Math.ceil((pausedAt + GUEST_PAUSE_MS) / 1000)
    )
    expect(told.guests[0].until).toBeLessThanOrEqual(
      Math.ceil((clock.now() + GUEST_PAUSE_MS) / 1000)
    )
    const refused = await post('let me in', G)
    expect(refused && 'refused' in refused && refused.refused).toBe('paused')
    expect(await post('still here', H)).toMatchObject({ message: { content: 'still here' } })
  }, 180_000)

  test('text where guests may not send is refused, and a post after chat ends is hidden', async () => {
    const { clock, bridge, owner, ann, room, ch, me, post, rows } = await world()
    const staff = (await owner.servers.addChannel(room, 'staff', { restrictView: true })) as string
    expect(await post('in staff', G, staff)).toBeNull()
    expect(await post('bad id', 'nobody')).toBeNull()
    await owner.servers.setOverwrite(room, ch, 'r:everyone', 0, P.SendMessages)
    await pump(
      clock,
      async () => (await post('blocked')) === null,
      'a channel where members without roles may not send takes no guest text'
    )
    await owner.servers.setOverwrite(room, ch, 'r:everyone', 0, 0)
    await pump(clock, async () => (await post('back')) !== null, 'the channel takes text again')
    await owner.servers.emitter.setVisitors(room, { chat: false })
    await pump(clock, async () => (await post('closed')) === null, 'guest text ended')

    // A bridge that posts for a guest anyway shows nowhere; a member naming a guest shows as
    // themselves; neither costs a strike.
    await pump(
      clock,
      () => bridge.parts.servers.sumOf(room).visitors?.chat === false,
      'the bridge read that chat ended'
    )
    const late = await bridge.parts.servers.messages.send(room, { ch, body: 'too late', guest: G })
    await pump(
      clock,
      async () => (await owner.servers.loadChannel(room, ch)).messages.length > 0,
      'the owner holds the channel'
    )
    await clock.advance(5_000)
    expect((await rows(owner)).some(m => m.id === late)).toBe(false)
    expect((await rows(ann)).some(m => m.id === late)).toBe(false)
    void me
    const forged = await signed(ann, room, 'msg', { ch, body: 'I am a guest', g: G })
    expect(await deliver(owner, room, forged.wire, clock.now())).toBe('new')
    await pump(
      clock,
      async () => (await rows(owner)).some(m => m.body === 'I am a guest'),
      'the forged one arrives'
    )
    const plain = (await rows(owner)).find(m => m.body === 'I am a guest')!
    expect([plain.sender, plain.guest]).toEqual([ann.node.ik, undefined])
    for (const l of owner.servers.sync.linksOf(room)) expect(l.session.strikes).toBe(0)
  }, 180_000)
})
