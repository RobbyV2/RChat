import { expect, test } from 'bun:test'
import { Hub, ManualClock, joinWithCode, makeMember, pump, type Member } from './p2p_server_net'
import type { PeerStageAction } from '../p2p/stage_live'
import type { VoiceMedia } from '../p2p/voice'
import { keyId, newKeyPair } from '../p2p/keys'
import { b64u, randomBytes } from '../p2p/canonical'
import { readRecords, signRecord, signStatus, readStatus } from '../p2p/stage_frames'
import { stageMesh, type StageSeat } from '../p2p/stage_floor'

class Media implements VoiceMedia {
  choices = { cameraAllowed: true, screenAllowed: true }
  users: string[] = []
  setMediaChoices(v: typeof this.choices) {
    this.choices = v
  }
  async join() {}
  sync(users: string[]) {
    this.users = users
  }
  leave() {
    this.users = []
  }
  async onSignal() {}
}

async function stagePair() {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const room = await a.servers.create('Stage')
  await joinWithCode(clock, a, room, b)
  const ch = await a.servers.addChannel(room, 'Hall', { kind: 'voice' })
  await pump(clock, () => b.servers.searchOps.isVoiceChannel(room, ch), 'voice', 200, 3000)
  const join = async (p: Member) => {
    const media = new Media()
    p.servers.voice.media = media
    await p.servers.voice.join(room, ch, {
      plan: { config: { iceServers: [] }, declared: [], hidesIp: false },
      muted: false,
    })
    return media
  }
  const left = await join(a)
  const right = await join(b)
  await pump(clock, () => right.users.length === 2 && left.users.length === 2, 'joined', 100, 3000)
  const state = (p: Member) => p.servers.voice.stages!.view(room, ch)
  const act = (p: Member, action: PeerStageAction) =>
    p.servers.voice.stages!.act({ room, ch }, p.node.ik, state(p)?.sid ?? null, action)
  return { clock, hub, a, b, room, ch, left, right, join, state, act }
}

test('standalone live peer floor, hands, accepted invite, demotion and end gate real media', async () => {
  const { a, b, clock, state, act, right } = await stagePair()
  const alice = a.node.ik,
    bob = b.node.ik
  await expect(act(b, { action: 'start', topic: 'No' })).rejects.toThrow('moderator')
  await act(a, { action: 'start', topic: 'Music' })
  await pump(clock, () => state(b)?.topic === 'Music', 'live', 250, 2500)
  expect(state(b)?.speakers).toEqual([alice])
  expect(b.servers.voice.myRights()).toEqual({ speak: false, video: false })
  expect(right.choices.cameraAllowed).toBe(false)
  await pump(clock, () => state(b)?.status === 'live', 'presence', 100, 2000)
  await act(b, { action: 'raise_hand' })
  await pump(clock, () => state(a)?.hands.includes(bob) === true, 'hand', 100, 2000)
  await act(a, { action: 'invite', username: bob })
  await pump(clock, () => !!state(b)?.invited, 'invite', 100, 2000)
  expect(b.servers.voice.myRights().speak).toBe(false)
  await act(b, { action: 'accept', invite: state(b)!.invited! })
  await pump(clock, () => state(a)?.speakers.includes(bob) === true, 'accepted', 100, 2000)
  expect(b.servers.voice.myRights().speak).toBe(true)
  await act(a, { action: 'spotlight', users: [bob] })
  await pump(clock, () => state(b)?.spotlight[0] === bob, 'spotlight', 100, 2000)
  await act(a, { action: 'move_down', username: bob })
  await pump(clock, () => !b.servers.voice.myRights().speak, 'demoted', 100, 2000)
  expect(state(b)?.spotlight).toEqual([])
  await act(a, { action: 'end' })
  await pump(clock, () => state(b)?.sid === null, 'end', 250, 3000)
  expect(b.servers.voice.myRights().speak).toBe(true)
  expect(right.choices.cameraAllowed).toBe(true)
}, 20000)

test('stage signatures bind a channel, keep unknown fields compatible and reject tampering', () => {
  const k = newKeyPair()
  const signer = { dk: keyId(k.pk), sk: k.sk }
  const by = keyId(newKeyPair().pk)
  const at = { room: b64u(randomBytes(32)), ch: b64u(randomBytes(8)) }
  const sid = b64u(randomBytes(16))
  const rec = signRecord(
    at,
    { sid, by, kind: 'start', topic: 'Live', on: true, n: 1, at: 1, ap: [at.room], v: 0 },
    signer
  )
  const wire = { ...rec.signed, rec: { ...rec.signed.rec, future: 1 } }
  expect(readRecords(at, [wire], () => true)).toEqual([rec])
  expect(readRecords(at, [wire], () => false)).toEqual([])
  expect(readRecords(at, [{ rec: { kind: 'later' } }], () => true)).toEqual([])
  expect(() => readRecords({ ...at, ch: b64u(randomBytes(8)) }, [wire], () => true)).toThrow()
  expect(() =>
    readRecords(at, [{ ...wire, rec: { ...wire.rec, topic: 'tampered' } }], () => true)
  ).toThrow()
  const present = signStatus(
    {
      ...at,
      t: 'gpresent',
      sid,
      ik: by,
      n: 3,
      dk: signer.dk,
      hand: true,
      dg: b64u(randomBytes(8)),
    },
    signer
  )
  expect(readStatus({ ...present, future: 1 }, by, at)).toEqual(present)
  expect(() => readStatus({ ...present, hand: false }, by, at)).toThrow()
})

test('signed but unauthorized stage records are ignored, and reconciliation repairs a missed live change', async () => {
  const { a, b, clock, state, act, room, ch } = await stagePair()
  const bk = b.node.author()!.dk
  const key = { dk: keyId(bk.pk), sk: bk.sk }
  const ap = (
    await b.servers['host'].plan(room, { t: 'revent', L: 'c', a: b.node.ik, dev: key.dk })
  ).ap
  const created = signRecord(
    { room, ch },
    {
      sid: b64u(randomBytes(16)),
      kind: 'start',
      topic: 'Forged',
      on: true,
      by: b.node.ik,
      ap,
      at: clock.now(),
      v: 0,
      n: clock.now(),
    },
    key
  )
  await b.node.readySessions(a.node.ik)[0].send({ t: 'gstage', room, ch, recs: [created.signed] })
  await clock.advance(1000)
  expect(state(a)?.sid).toBeNull()
  await act(a, { action: 'start', topic: 'Real' })
  await pump(clock, () => state(b)?.topic === 'Real', 'start', 100, 2000)
  const s = a.node.readySessions(b.node.ik)[0]
  const send = s.send.bind(s)
  let dropped = false
  s.send = async m => {
    if (!dropped && m.t === 'gstage') {
      dropped = true
      return
    }
    return send(m)
  }
  await act(a, { action: 'topic', topic: 'Repaired' })
  await pump(clock, () => dropped, 'dropped', 100, 1000)
  expect(state(b)?.topic).toBe('Real')
  await pump(clock, () => state(b)?.topic === 'Repaired', 'digest repair', 5000, 1000)
  expect(a.servers.views.view(room)?.stages?.[ch].sid).toBe(state(b)?.sid)
}, 20000)

test('moderator mute spans leaves and stage boundaries, keep-out denies re-entry until lifted', async () => {
  const { a, b, clock, state, act, room, ch, join } = await stagePair()
  const username = b.node.ik
  await act(a, { action: 'mute_for', username, seconds: 3600 })
  await pump(clock, () => !b.servers.voice.myRights().speak, 'muted', 200, 2000)
  expect(b.servers.voice.myRights().video).toBe(true)
  await act(a, { action: 'start', topic: 'Welcome' })
  await act(a, { action: 'end' })
  await pump(
    clock,
    () => state(b)?.sid === null && state(b)?.muted.includes(username) === true,
    'sticky',
    200,
    2000
  )
  b.servers.voice.leave()
  await join(b)
  expect(b.servers.voice.myRights().speak).toBe(false)
  await pump(
    clock,
    () => a.servers.voice.channels(room)[ch].some(x => x.ik === username),
    'back',
    500,
    1000
  )
  await act(a, { action: 'mute', username, muted: false })
  await pump(clock, () => b.servers.voice.myRights().speak, 'unmuted', 500, 1000)
  await act(a, { action: 'keepout', username, seconds: 300 })
  await pump(clock, () => b.servers.voice.current() === null, 'disconnected', 500, 1000)
  await expect(join(b)).rejects.toThrow("can't join")
  await act(a, { action: 'allow', username })
  await pump(clock, () => !state(b)?.keptOut.length, 'allowed', 500, 1000)
  await join(b)
  expect(b.servers.voice.current()).toEqual({ room, ch })
}, 20000)

test('a scheduled floor uses the same peer controls and is released when its event ends', async () => {
  const { a, b, clock, state, act, room, ch } = await stagePair()
  const events = a.servers.roomEvents
  await events.write(
    room,
    {
      action: 'create',
      ch,
      details: {
        title: 'Panel',
        description: 'Welcome',
        starts_at: Math.floor(clock.now() / 1000) + 3600,
        ends_at: null,
      },
    },
    () => true
  )
  const id = (await events.list(room)).events[0].id
  await events.write(room, { action: 'start', ch, id }, () => true)
  await pump(clock, () => state(b)?.scheduled === true, 'event', 500, 2000)
  expect(state(b)?.topic).toBe('Panel')
  expect(b.servers.voice.myRights().speak).toBe(false)
  await act(a, { action: 'move_up', username: b.node.ik })
  await pump(clock, () => b.servers.voice.myRights().speak, 'speaker', 500, 2000)
  await act(b, { action: 'move_down', username: b.node.ik })
  await pump(clock, () => !state(a)?.speakers.includes(b.node.ik), 'step down', 500, 2000)
  await events.write(room, { action: 'end', ch, id }, () => true)
  await pump(clock, () => !state(b)?.sid && b.servers.voice.myRights().speak, 'released', 500, 2000)
}, 20000)

test('a reconnect restores the floor, but a replaced identity and a disabled room cannot act', async () => {
  const { a, b, clock, state, act, room, ch } = await stagePair()
  await act(a, { action: 'start', topic: 'Tour' })
  await pump(clock, () => state(b)?.topic === 'Tour', 'live', 100, 1000)
  const old = b.node.ik
  const sid = state(b)!.sid
  await b.node.setPaused(true)
  await act(a, { action: 'topic', topic: 'Back' })
  await b.node.setPaused(false)
  await pump(clock, () => state(b)?.topic === 'Back', 'reconnect', 1000, 2000)
  await b.node.resetIdentity()
  expect(b.servers.voice.current()).toBeNull()
  await expect(
    b.servers.voice.stages!.act({ room, ch }, old, sid, { action: 'raise_hand' })
  ).rejects.toThrow('changed')
  await a.servers.emitter.setFeatures(room, { calls: false })
  await pump(clock, () => a.servers.voice.current() === null, 'off', 500, 1500)
  expect(state(a)).toBeNull()
}, 20000)

test('a moderator can lower hands, and cannot promote into an open microphone', async () => {
  const { a, b, clock, state, act, room, ch, right } = await stagePair()
  const username = b.node.ik
  let muted = 0
  b.servers.voice.holdMuted = () => {
    muted++
  }
  await act(a, { action: 'start', topic: 'Live' })
  await pump(clock, () => state(b)?.status === 'live', 'live', 200, 2000)
  await act(b, { action: 'raise_hand' })
  await pump(clock, () => !!state(a)?.hands.length, 'hand', 200, 2000)
  await act(a, { action: 'lower' })
  await pump(clock, () => state(b)?.lowered.includes(username) === true, 'lower', 200, 2000)
  expect(state(b)?.hands).toEqual([])
  await expect(act(b, { action: 'raise_hand' })).rejects.toThrow('minutes')
  await a.servers.emitter.setChannelFeatures(room, ch, { video: false })
  await pump(
    clock,
    () => !b.servers.voice.mediaChoices(room, ch).cameraAllowed,
    'camera off',
    200,
    2000
  )
  await act(a, { action: 'move_up', username })
  await pump(clock, () => b.servers.voice.myRights().speak, 'promoted', 200, 2000)
  expect(muted).toBe(1)
  expect(right.choices).toEqual({ cameraAllowed: false, screenAllowed: true })
  b.servers.voice.leave()
  await pump(clock, () => !state(a)?.speakers.includes(username), 'left', 200, 2000)
}, 20000)

test('speaker links cap audio and video separately while peers on the same SFU stay connected', () => {
  const seats: StageSeat[] = Array.from({ length: 41 }, (_, i) => ({
    ik: String(i),
    joined: i,
    video: false,
  }))
  const speaker = { ik: 'mod', joined: 0, video: false, host: 'room' }
  const stage = {
    speakers: ['mod'],
    keptOut: [],
    sid: 'stage',
    status: 'live' as const,
    on: true,
    topic: null,
    spotlight: [],
    muted: [],
  }
  seats.push(speaker)
  expect(stageMesh('mod', stage, seats).meshOmit).toEqual(['40'])
  expect(stageMesh('40', stage, seats).meshFull).toBe(true)
  speaker.video = true
  seats[2].host = 'room'
  expect(stageMesh('mod', stage, seats).meshOmit?.length).toBe(32)
  expect(stageMesh('8', stage, seats).meshFull).toBeUndefined()
  expect(stageMesh('9', stage, seats).meshFull).toBe(true)
  expect(
    stageMesh(
      '40',
      stage,
      seats.map(p => ({ ...p, host: 'room' }))
    ).meshFull
  ).toBeUndefined()
})

test('a departed moderator freezes an existing speaker, rejoining brings the same session back', async () => {
  const { a, b, clock, state, act, join } = await stagePair()
  await act(a, { action: 'start', topic: 'Q and A' })
  await act(a, { action: 'move_up', username: b.node.ik })
  await pump(clock, () => state(b)?.speakers.includes(b.node.ik) === true, 'speaking', 200, 2000)
  const sid = state(b)!.sid
  a.servers.voice.leave()
  await pump(clock, () => state(b)?.status === 'frozen', 'frozen', 500, 2000)
  expect(b.servers.voice.myRights().speak).toBe(true)
  await join(a)
  await pump(clock, () => state(b)?.status === 'live', 'back', 500, 2000)
  expect(state(b)?.sid).toBe(sid)
  await act(b, { action: 'move_down', username: b.node.ik })
  expect(b.servers.voice.myRights().speak).toBe(false)
}, 20000)

test('a signed grant is judged at its ACL heads, and a demoted moderator cannot make a new one', async () => {
  const { P } = await import('../p2p/state')
  const { a, b, room, ch, clock, state, act } = await stagePair()
  await a.servers.setOverwrite(room, ch, 'u:' + b.node.ik, P.ManageMessages, 0)
  await pump(clock, () => state(b)?.moderator === true, 'room-specific moderation', 500, 2000)
  await act(b, { action: 'start', topic: 'Talk' })
  await pump(clock, () => state(a)?.topic === 'Talk', 'signed start', 500, 2000)
  await expect(act(b, { action: 'mute', username: a.node.ik, muted: true })).rejects.toThrow(
    'moderator'
  )
  await expect(act(b, { action: 'invite', username: a.node.ik })).rejects.toThrow('moderator')
  await expect(act(b, { action: 'move_up', username: a.node.ik })).rejects.toThrow('moderator')
  // Check the receiving evaluator as well as the sending UI and runtime.
  const dev = keyId(b.node.author()!.dk.pk)
  const { ap } = await b.servers['host'].plan(room, { t: 'revent', L: 'c', a: b.node.ik, dev })
  const ops = ['start', 'invite', 'up', 'down', 'mute', 'unmute', 'keepout', 'allow']
  const decisions = await a.servers['host'].stageAuthority(
    room,
    ops.map((t, seq) => ({
      id: b64u(randomBytes(32)),
      t,
      a: b.node.ik,
      dev,
      seq: seq + 1,
      ap,
      ts: clock.now(),
      c: { ch, to: a.node.ik },
    }))
  )
  expect(decisions).toEqual([true, false, false, false, false, false, false, false])
  await a.servers.setOverwrite(room, ch, 'u:' + b.node.ik, 0, 0)
  await pump(clock, () => state(b)?.moderator === false, 'grant removed', 500, 2000)
  expect(state(a)?.speakers).toContain(b.node.ik)
  await expect(act(b, { action: 'topic', topic: 'Denied' })).rejects.toThrow('moderator')
  expect(state(a)?.topic).toBe('Talk')
}, 20000)

test('expired room mutes release audio and a pending stage action cannot cross a leave', async () => {
  const { a, b, act, state, clock, room, ch } = await stagePair()
  await act(a, { action: 'mute_for', username: b.node.ik, seconds: 3600 })
  await pump(clock, () => !b.servers.voice.myRights().speak, 'timed mute', 250, 1200)
  const until = state(b)!.muteUntil[b.node.ik]
  expect(until).toBeGreaterThan(clock.now())
  clock.t = until
  b.servers.voice.stages!.tick()
  expect(b.servers.voice.myRights().speak).toBe(true)
  const pending = a.servers.voice.stages!.act({ room, ch }, a.node.ik, null, {
    action: 'start',
    topic: 'Late',
  })
  a.servers.voice.leave()
  await expect(pending).rejects.toThrow('changed')
  expect(state(a)?.sid).toBeNull()
}, 20000)
