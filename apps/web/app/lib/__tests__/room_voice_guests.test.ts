import { afterEach, describe, expect, test } from 'bun:test'
import { startBridge } from '../p2p/bridge/bridge'
import type { Message } from '../p2p/frames'
import { visitorVoice } from '../p2p/acl/rules'
import { chanFactsOf } from '../p2p/state'
import { RULES_NEXT } from '../p2p/acl/rules'
import { bit, toWire } from '../perms'
import type { VoiceMedia } from '../p2p/voice'
import {
  GuestRoster,
  guestIdOf,
  guestLeg,
  guestVoiceName,
  readGuestFrame,
  rtcGuest,
} from '../p2p/voice_guests'
import type { RtcPayload } from '../types'
import { FakeRelay } from './bridge_relay'
import { own } from './helpers/fixture'
import {
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopAll,
  type Member,
} from './p2p_server_net'

afterEach(stopAll)

const G = '0123456789abcdef'
const H = 'fedcba9876543210'
const ROOM = 'A'.repeat(43)

const refusal = (run: Promise<unknown>) =>
  run.then(
    () => null,
    (e: unknown) => (e instanceof Error ? e.message : String(e))
  )

describe('the frames and lists of guests in voice', () => {
  test('a gvguest frame names a room, a voice channel and a guest; malformed fields strike', () => {
    const f = { t: 'gvguest', room: ROOM, ch: 'AAAAAAAAAAA', g: G, on: true, n: 5 }
    expect(readGuestFrame({ ...f, h: true, later: 1 })).toEqual({ v: { ...f, h: true } } as never)
    expect(readGuestFrame({ ...f, h: false })).toEqual({ v: f } as never)
    for (const bad of [
      { ...f, g: 'ABCDEF0123456789' },
      { ...f, on: 'yes' },
      { ...f, n: -1 },
      { ...f, h: 1 },
      { ...f, ch: '' },
      { ...f, room: 'room' },
      { t: 'gvguest', room: ROOM },
    ])
      expect('strike' in readGuestFrame(bad)).toBe(true)
    expect(rtcGuest({ to: 'x' })).toBeUndefined()
    expect(rtcGuest({ g: G })).toBe(G)
    expect(rtcGuest({ g: 'nobody' })).toBeNull()
    expect(guestIdOf(guestVoiceName(G))).toBe(G)
    expect(guestIdOf(`@guest:${G.toUpperCase()}`)).toBeNull()
    expect(guestIdOf('alice')).toBeNull()
  })

  test('the newest frame of the seating bridge counts; another bridge cannot move the guest', () => {
    const r = new GuestRoster(60_000)
    const f = (n: number, on = true, ch = 'a') =>
      ({ t: 'gvguest', room: ROOM, ch, g: G, on, n }) as const
    expect(r.apply(ROOM, f(1), 'b1', 0)).toBe(true)
    expect(r.apply(ROOM, f(5, true, 'b'), 'b2', 10)).toBe(false)
    expect(r.apply(ROOM, f(1), 'b1', 10)).toBe(false)
    expect(r.apply(ROOM, f(2, true, 'b'), 'b1', 20)).toBe(true)
    expect(r.in(ROOM, 'b', 20)).toEqual([G])
    expect([...r.vias(ROOM, 'b', 20)]).toEqual(['b1'])
    expect(r.prune(60_021)).toEqual([ROOM])
    expect(r.state(ROOM, G, 60_021)).toBeNull()
    expect(r.apply(ROOM, f(3), 'b1', 70_000)).toBe(true)
    expect(r.apply(ROOM, f(4, false), 'b1', 70_001)).toBe(true)
    expect(r.count(ROOM, 'a', 70_001)).toBe(0)
  })

  test('a delayed seat cannot bring back a guest after a newer departure', () => {
    const r = new GuestRoster(60_000)
    const frame = { t: 'gvguest', room: ROOM, ch: 'a', g: G, on: true, n: 3 } as const
    expect(r.apply(ROOM, frame, 'bridge', 10)).toBe(true)
    expect(r.apply(ROOM, { ...frame, on: false, n: 5 }, 'bridge', 11)).toBe(true)
    expect(r.apply(ROOM, { ...frame, n: 4 }, 'bridge', 12)).toBe(false)
    expect(r.state(ROOM, G, 13)).toBeNull()
    expect(r.apply(ROOM, { ...frame, n: 6 }, 'bridge', 14)).toBe(true)
    expect(r.state(ROOM, G, 14)?.since).toBe(14)
  })

  test('a leg with a guest goes through the relay only when there is one', () => {
    const relayed = { iceServers: [{ urls: ['turn:relay.example:3478'] }] }
    expect(guestLeg(relayed)).toEqual({ ...relayed, iceTransportPolicy: 'relay' })
    const stun = { iceServers: [{ urls: 'stun:stun.example' }] }
    expect(guestLeg(stun)).toBe(stun)
    expect(guestLeg({})).toEqual({})
  })
})

class FakeMedia implements VoiceMedia {
  users: string[] = []
  heard: [string, RtcPayload][] = []
  async join() {}
  sync(users: string[]) {
    this.users = users
  }
  setMediaChoices() {}
  leave() {
    this.users = []
  }
  async onSignal(from: string, payload: RtcPayload) {
    this.heard.push([from, payload])
  }
}

const plan = { config: { iceServers: [] }, declared: [], hidesIp: false }

let seq = 0

// A room published through a bridge on an in-memory relay that lets visitors read and guests
// into voice, with a voice channel, its owner and a member without roles, both in the channel.
const world = async () => {
  const hub = new Hub()
  const clock = new ManualClock()
  const relay = new FakeRelay()
  const member = (name: string) =>
    makeMember(hub, name, clock, { node: { transport: relay.member(hub.transport()) } })
  const bridge = own(
    await startBridge({ open: relay.open, clock, db: `voice-${seq++}-${Math.random()}` }),
    b => b.stop()
  )
  await pump(clock, () => relay.hello !== null && relay.rooms !== null, 'the bridge said hello', 50)
  const owner = await member('Owner')
  const room = await owner.servers.create('Choir')
  await pump(clock, () => owner.servers.myMembership(room) === 'join', 'the room exists', 50)
  const me = bridge.parts.node.ik
  await owner.servers.emitter.setVisitors(room, { publish: me })
  let reply: Record<string, unknown> | null = null
  void relay.join(await owner.servers.issueCode(room, 3_600_000)).then(r => {
    reply = r
  })
  await pump(clock, () => reply !== null, 'the bridge answered', 1_000, 60_000)
  await bridge.rooms.settled()
  await owner.servers.emitter.setVisitors(room, { read: true, voice: true })
  await pump(clock, () => relay.rooms?.[0]?.voice === true, 'guest voice is reported')
  const ann = await member('Ann')
  await joinWithCode(clock, owner, room, ann)
  const ch = (await owner.servers.addChannel(room, 'Stage', { kind: 'voice' })) as string
  await pump(
    clock,
    () =>
      [ann, bridge.parts].every(m => m.servers.views.view(room)?.channels.some(c => c.id === ch)),
    'everyone holds the voice channel'
  )
  const media = new Map<Member, FakeMedia>()
  for (const m of [owner, ann]) {
    const fake = new FakeMedia()
    media.set(m, fake)
    m.servers.voice.media = fake
    await m.servers.voice.join(room, ch, { plan, muted: false })
  }
  await pump(
    clock,
    () => (bridge.parts.servers.voice.channels(room)[ch] ?? []).length === 2,
    'the bridge hears both in the channel'
  )
  const seat = async (g: string, at = ch) => {
    let got: { data: unknown } | null = null
    void relay.ask('voice', room, { ch: at, g }).then(data => {
      got = { data }
    })
    await pump(clock, () => got !== null, 'the bridge answered the seat', 50)
    return (got as unknown as { data: unknown }).data
  }
  const listed = (m: Member) => (m.servers.views.view(room)?.voice[ch] ?? []).map(u => u.ik)
  const said = (op: string) => relay.said.filter(m => m.op === op)
  return { clock, relay, bridge, owner, ann, room, ch, me, media, seat, listed, said }
}

describe('guests in the voice of a published room', () => {
  test('the bridge seats a guest, members connect to it and the negotiation passes both ways', async () => {
    const { clock, relay, owner, ann, room, ch, me, media, seat, listed, said } = await world()
    expect(await seat(G)).toEqual({})
    const name = guestVoiceName(G)
    await pump(clock, () => listed(ann).includes(name), 'Ann hears of the guest')
    await pump(clock, () => media.get(ann)!.users.includes(name), 'Ann connects to the guest')
    expect(listed(owner)).toContain(name)
    await pump(
      clock,
      () => said('vstate').some(m => (m.users as { id: string }[]).some(u => u.id === name)),
      'the instance hears who is in the channel'
    )
    const state = said('vstate').at(-1) as { ch: string; users: Record<string, unknown>[] }
    expect(state.ch).toBe(ch)
    expect(state.users.map(u => u.id).sort()).toEqual([ann.node.ik, owner.node.ik, name].sort())
    expect(state.users.find(u => u.id === name)).toEqual({
      id: name,
      name: 'Guest 0123',
      guest: true,
    })
    expect(state.users.find(u => u.id === ann.node.ik)?.name).toBe('Ann')

    ann.servers.voice.send(name, { p2pRoom: room, ch }, { sid: 'a1' })
    await pump(clock, () => said('vrtc').length > 0, 'the bridge passes the step to the instance')
    expect(said('vrtc')[0]).toEqual({
      op: 'vrtc',
      room,
      g: G,
      from: ann.node.ik,
      payload: { sid: 'a1' },
    })
    relay.tell({ op: 'vrtc', room, g: G, to: ann.node.ik, payload: { sid: 'b1' } })
    await pump(clock, () => media.get(ann)!.heard.length > 0, 'the guest step reaches Ann')
    expect(media.get(ann)!.heard[0]).toEqual([name, { sid: 'b1' }])
    expect(media.get(owner)!.heard).toEqual([])

    relay.tell({ op: 'vleave', room, g: G })
    await pump(clock, () => !listed(ann).includes(name), 'the guest left')
    for (const s of ann.node.allReady())
      expect([s.remote?.ik === me, s.strikes]).toEqual([s.remote?.ik === me, 0])
  }, 180_000)

  test('members take a guest only from a listed bridge while the room lets guests into voice', async () => {
    const { clock, bridge, owner, ann, room, ch, seat, listed, said } = await world()
    // A member that is no bridge says it seats a guest: ignored, at no cost.
    const forged = { t: 'gvguest', room, ch, g: H, on: true, n: clock.now() }
    for (const s of owner.node.readySessions(ann.node.ik))
      await s.send(forged as unknown as Message)
    await clock.advance(2_000)
    expect(listed(ann)).not.toContain(guestVoiceName(H))
    for (const s of ann.node.readySessions(owner.node.ik)) expect(s.strikes).toBe(0)

    expect(await seat(G)).toEqual({})
    await pump(clock, () => listed(ann).includes(guestVoiceName(G)), 'the guest is in')
    await owner.servers.setOverwrite(room, ch, 'r:everyone', 0, toWire(bit('Connect'), RULES_NEXT))
    await pump(clock, () => !listed(ann).includes(guestVoiceName(G)), 'members drop the guest')
    await pump(
      clock,
      () => said('vout').some(m => m.g === G),
      'the bridge ends the seat and tells the instance'
    )
    expect(visitorVoice(chanFactsOf(bridge.parts.servers.sumOf(room)), ch).connect).toBe(false)
    expect(await seat(H)).toBeNull()
    await owner.servers.setOverwrite(room, ch, 'r:everyone', 0, 0)
    await pump(clock, async () => (await seat(H)) !== null, 'the channel takes guests again')
    await owner.servers.emitter.setVisitors(room, { voice: false })
    await pump(clock, () => !listed(ann).includes(guestVoiceName(H)), 'guest voice ended')
    expect(await seat(G)).toBeNull()
  }, 180_000)

  test('a moderator mutes and disconnects a guest; the bridge and the instance follow', async () => {
    const { clock, relay, owner, ann, room, ch, seat, said } = await world()
    expect(await seat(G)).toEqual({})
    const name = guestVoiceName(G)
    const shown = (m: Member) => m.servers.views.view(room)?.voice[ch]?.find(u => u.ik === name)
    await pump(clock, () => shown(ann) !== undefined, 'Ann hears of the guest')
    expect(shown(ann)?.silenced).toBeUndefined()
    expect(await refusal(ann.servers.guestMods.muteVoiceGuest(room, G, true))).toBe(
      'Needs the Timeout members permission'
    )
    expect(await refusal(ann.servers.guestMods.disconnectVoiceGuest(room, G))).toBe(
      'Needs the Kick permission'
    )
    await owner.servers.guestMods.muteVoiceGuest(room, G, true)
    await pump(clock, () => shown(ann)?.silenced === true, 'nobody plays the guest')
    expect(shown(ann)?.hushed).toBe(true)
    await pump(
      clock,
      () => said('voiced').some(m => (m.guests as { g: string; muted?: number }[])[0]?.muted),
      'the mute is reported'
    )
    await owner.servers.guestMods.muteVoiceGuest(room, G, false)
    await pump(clock, () => shown(ann)?.silenced === undefined, 'the guest is heard again')
    await owner.servers.guestMods.disconnectVoiceGuest(room, G)
    await pump(clock, () => shown(ann) === undefined, 'the guest is out')
    await pump(
      clock,
      () => said('voiced').some(m => (m.guests as { g: string; out?: number }[])[0]?.out),
      'the disconnect is reported'
    )
    expect(said('vout').some(m => m.g === G)).toBe(true)
    const banned = relay.said.findIndex(
      m => m.op === 'voiced' && (m.guests as { g: string; out?: number }[])[0]?.out
    )
    const ended = relay.said.findIndex(m => m.op === 'vout' && m.g === G)
    expect(banned).toBeLessThan(ended)
    expect(await seat(G)).toBeNull()
  }, 180_000)
})
