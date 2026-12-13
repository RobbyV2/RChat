import { describe, expect, test } from 'bun:test'
import { Hub, ManualClock } from './p2p_net'
import {
  general,
  joinWithCode,
  makeMember,
  pump,
  restart,
  stopMember,
  type Member,
} from './p2p_server_net'
import { NO_VOICE, type VoiceMedia } from '../p2p/voice'
import { bit, toWire } from '../perms'
import { canBypassVoiceLimit } from '../p2p/state'
import { VOICE_CHANNEL_FULL } from '../voice_capacity'
import { AclWorld } from './p2p_acl_world'

class FakeMedia implements VoiceMedia {
  choices = { cameraAllowed: true, screenAllowed: true }
  setMediaChoices(choices: typeof this.choices) {
    this.choices = choices
  }
  users: string[] = []
  async join() {}
  sync(users: string[]) {
    this.users = users
  }
  leave() {
    this.users = []
  }
  async onSignal() {}
}

const plan = { config: { iceServers: [] }, declared: [], hidesIp: false }

const listed = (m: Member, room: string, ch: string) =>
  (m.servers.views.view(room)?.voice[ch] ?? []).map(u => u.ik).sort()

const failure = (p: Promise<unknown>) =>
  p.then(
    () => 'ok',
    (e: Error) => e.message
  )

describe('P2P server voice channels', () => {
  test('signed settings reach peers on other sites, survive a rename and reopen, and gate real admissions', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const alice = await makeMember(hub, 'Alice', clock, { servers: { voiceUserLimitMax: () => 3 } })
    const bob = await makeMember(hub, 'Bob', clock, { servers: { voiceUserLimitMax: () => 1 } })
    const room = await alice.servers.create('Voice club')
    await joinWithCode(clock, alice, room, bob)
    const ch = await alice.servers.addChannel(room, 'Lounge', { kind: 'voice' })
    const limit = (m: Member) =>
      m.servers.views.view(room)?.channels.find(c => c.id === ch)?.userLimit ?? 0
    expect(() =>
      alice.servers.emitter.editChannel(room, general(alice, room), { userLimit: 2 })
    ).toThrow('Only voice channels')
    for (const invalid of [4, -1, 1.5])
      expect(() => alice.servers.emitter.editChannel(room, ch, { userLimit: invalid })).toThrow(
        '0 to 3'
      )
    await alice.servers.emitter.editChannel(room, ch, { userLimit: 3 })
    await pump(
      clock,
      () => limit(bob) === 3,
      'the signed limit reaches a peer with a lower local maximum'
    )
    expect(await failure(bob.servers.emitter.editChannel(room, ch, { userLimit: 0 }))).not.toBe(
      'ok'
    )
    await alice.servers.emitter.editChannel(room, ch, { userLimit: 1 })
    await alice.servers.emitter.editChannel(room, ch, { name: 'Quiet' })
    expect(limit(alice)).toBe(1)
    await pump(
      clock,
      () => bob.servers.views.view(room)?.channels.some(c => c.name === 'Quiet') === true,
      'the rename arrives'
    )
    expect(limit(bob)).toBe(1)
    const join = (m: Member) => m.servers.voice.join(room, ch, { plan, muted: false })
    alice.servers.voice.media = new FakeMedia()
    bob.servers.voice.media = new FakeMedia()
    await join(alice)
    await pump(
      clock,
      () => listed(bob, room, ch).includes(alice.node.ik),
      'the member sees the occupied seat'
    )
    expect(await failure(join(bob))).toBe(VOICE_CHANNEL_FULL)
    const move = toWire(bit('MoveMembers'), 5)
    expect(move).toBe(1 << 26)
    await alice.servers.setOverwrite(room, ch, 'u:' + bob.node.ik, move, 0)
    await pump(
      clock,
      () =>
        !!(
          (bob.servers.views.view(room)?.channels.find(c => c.id === ch)?.perms ?? 0n) &
          bit('MoveMembers')
        ),
      'the channel mover grant arrives'
    )
    await join(bob)
    await pump(
      clock,
      () => listed(alice, room, ch).length === 2,
      'the mover and the incumbent share the call'
    )
    bob.servers.voice.leave()
    await pump(clock, () => listed(alice, room, ch).length === 1, 'the mover left')
    stopMember(alice)
    const reopened = await restart(hub, alice, clock)
    expect(limit(reopened)).toBe(1)
    await reopened.servers.emitter.editChannel(room, ch, { userLimit: 0 })
    await pump(clock, () => limit(bob) === 0, 'a later explicit zero releases the limit')
    expect(canBypassVoiceLimit(4, 0n, false)).toBe(false)
    expect(canBypassVoiceLimit(4, 0n, true)).toBe(true)
  }, 120_000)

  test('concurrent explicit changes keep the tighter limit across a legacy rename', () => {
    const w = new AclWorld({ model: false })
    w.genesis('A1', ['A'])
    w.ok('A2', 'device_add')
    const base = { id: 'lounge', kind: 'voice', name: 'Lounge', pos: 4 }
    const before = w.ok('A1', 'channel', base)
    w.ok('A1', 'channel', { ...base, userLimit: 5 })
    w.ok('A2', 'channel', { ...base, userLimit: 2 }, { ap: [before.id] })
    expect(w.ref.state().facts.channels.get(base.id)?.userLimit).toBe(2)
    w.ok('A1', 'channel', { ...base, name: 'Older client' })
    expect(w.ref.state().facts.channels.get(base.id)?.userLimit).toBe(2)
    w.ok('A1', 'channel', { ...base, userLimit: 10_001 })
    expect(w.ref.state().facts.channels.get(base.id)?.userLimit).toBe(2)
    w.ok('A1', 'channel', { ...base, userLimit: 0 })
    expect(w.ref.state().facts.channels.get(base.id)?.userLimit).toBeUndefined()
  })
  test('three join, all list and connect to each other, one leaves and the others go on', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const room = await a.servers.create('Voice club')
    await joinWithCode(clock, a, room, b)
    await joinWithCode(clock, a, room, c)
    const ch = await a.servers.addChannel(room, 'Lounge', { kind: 'voice' })
    await pump(
      clock,
      () =>
        [b, c].every(m =>
          m.servers.views.view(room)?.channels.some(x => x.id === ch && x.kind === 'voice')
        ),
      'the voice channel arrives'
    )
    // Text stays where it was: the system channel is still a text one.
    expect(a.servers.views.view(room)?.system.ch).toBe(general(a, room))
    expect(a.servers.searchOps.isChannel(room, ch)).toBe(false)
    expect(a.servers.searchOps.isVoiceChannel(room, ch)).toBe(true)

    const media = new Map<Member, FakeMedia>()
    for (const m of [a, b, c]) {
      const fake = new FakeMedia()
      media.set(m, fake)
      m.servers.voice.media = fake
      await m.servers.voice.join(room, ch, { plan, muted: false })
    }
    const all = [a, b, c].map(m => m.node.ik).sort()
    await pump(
      clock,
      () => [a, b, c].every(m => listed(m, room, ch).join() === all.join()),
      'everyone lists all three',
      2_000
    )
    await pump(
      clock,
      () => [a, b, c].every(m => [...media.get(m)!.users].sort().join() === all.join()),
      'everyone connects media to the other two',
      2_000
    )
    await a.servers.emitter.setChannelFeatures(room, ch, { video: false })
    await pump(
      clock,
      () => [a, b, c].every(m => !media.get(m)!.choices.cameraAllowed),
      'camera switch arrives'
    )
    expect([a, b, c].every(m => media.get(m)!.choices.screenAllowed)).toBe(true)
    await a.servers.emitter.setFeatures(room, { screen_share: false })
    await pump(
      clock,
      () => [a, b, c].every(m => !media.get(m)!.choices.screenAllowed),
      'screen switch arrives'
    )
    expect([a, b, c].every(m => media.get(m)!.users.length === 3)).toBe(true)
    // Sessions with participants are kept outside the rooms' budget.
    expect(a.servers.voice.keeps(b.node.ik)).toBe(true)
    expect(a.servers.voice.keeps(c.node.ik)).toBe(true)

    c.servers.voice.leave()
    const two = [a, b].map(m => m.node.ik).sort()
    await pump(
      clock,
      () =>
        [a, b].every(
          m =>
            listed(m, room, ch).join() === two.join() &&
            [...media.get(m)!.users].sort().join() === two.join()
        ),
      'the others go on without Carol',
      2_000
    )
    expect(listed(c, room, ch)).toEqual(two)
    expect(a.servers.voice.keeps(c.node.ik)).toBe(false)
    // Still there after several refreshes.
    await clock.advance(70_000)
    await pump(clock, () => listed(a, room, ch).join() === two.join(), 'still listed', 2_000)
  }, 120_000)

  test('we leave voice when our channel is deleted or we lose view of it', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Voice club')
    await joinWithCode(clock, a, room, b)
    const ch = await a.servers.addChannel(room, 'Lounge', { kind: 'voice' })
    const ch2 = await a.servers.addChannel(room, 'Stage', { kind: 'voice' })
    await pump(
      clock,
      () => [ch, ch2].every(id => b.servers.views.view(room)?.channels.some(x => x.id === id)),
      'the channels arrive'
    )
    b.servers.voice.media = new FakeMedia()
    await b.servers.voice.join(room, ch, { plan, muted: false })
    await a.servers.emitter.setFeatures(room, { calls: false })
    await pump(clock, () => b.servers.voice.current() === null, 'the room turns off voice')
    expect(await failure(b.servers.voice.join(room, ch, { plan, muted: false }))).toBe(NO_VOICE)
    expect(await a.servers.searchOps.voiceAllowed(room, ch, b.node.ik)).toBe(false)
    await a.servers.emitter.setFeatures(room, { calls: true })
    await pump(
      clock,
      () => b.servers.views.view(room)?.features.calls === true,
      'the room reopens voice'
    )
    await b.servers.voice.join(room, ch, { plan, muted: false })
    await a.servers.emitter.editChannel(room, ch, { gone: true })
    await pump(clock, () => b.servers.voice.current() === null, 'out of the deleted channel')
    await b.servers.voice.join(room, ch2, { plan, muted: false })
    // Only who may view it now: Bob may not.
    await a.servers.emitter.editChannel(room, ch2, { restrict_view: true } as { name?: string })
    await pump(clock, () => b.servers.voice.current() === null, 'out of the channel Bob lost')
  }, 120_000)

  test('a view answer for a state that changed meanwhile is asked again, never cached', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Voice club')
    await joinWithCode(clock, a, room, b)
    const ch = await a.servers.addChannel(room, 'Lounge', { kind: 'voice' })
    const inner = a.servers as unknown as {
      host: { viewable: (...x: unknown[]) => Promise<boolean[]> }
      rts: Map<string, { sum: object; views: Map<string, boolean> }>
    }
    const rt = inner.rts.get(room)!
    // The first answer (yes) comes for a state that a revocation replaced meanwhile; the second
    // (asked again) says no.
    const answers = [true, false]
    inner.host.viewable = async () => {
      const ok = answers.shift() ?? false
      if (ok) rt.sum = { ...rt.sum }
      return [ok]
    }
    expect(await a.servers.searchOps.voiceAllowed(room, ch, b.node.ik)).toBe(false)
    expect(rt.views.get(`${b.node.ik}\n${ch}`)).toBe(false)
  }, 120_000)

  test('a channel only some may view: others can neither join nor see who is in it', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Staff')
    await joinWithCode(clock, a, room, b)
    const ch = await a.servers.addChannel(room, 'Office', { kind: 'voice', restrictView: true })
    await pump(clock, () => !!b.servers.sumOf(room).channels[ch], 'the channel arrives')
    // A channel Bob may not view isn't listed for him at all (the view gate).
    expect(b.servers.views.view(room)?.channels.some(x => x.id === ch)).toBe(false)
    a.servers.voice.media = new FakeMedia()
    b.servers.voice.media = new FakeMedia()
    await a.servers.voice.join(room, ch, { plan, muted: false })
    expect(listed(a, room, ch)).toEqual([a.node.ik])
    await clock.advance(25_000)
    await pump(clock, () => true, 'settled')
    expect(listed(b, room, ch)).toEqual([])
    expect(await failure(b.servers.voice.join(room, ch, { plan, muted: false }))).toBe(NO_VOICE)
    // Leaving the room leaves its voice.
    await a.servers.voice.join(room, ch, { plan, muted: false })
    expect(a.servers.voice.current()).toEqual({ room, ch })
    await a.servers.roles.leave(room)
    await pump(clock, () => a.servers.voice.current() === null, 'out of voice')
  }, 120_000)
})
