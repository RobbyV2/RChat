import { describe, expect, test } from 'bun:test'
import {
  canAct,
  copyBudget,
  livePresence,
  maySend,
  reduceP2p,
  stageCapacity,
  stepStage,
  validRecord,
  videoAllocation,
  type Person,
  type Room,
  type StageRecord,
} from '../room_stage'

const person = (over: Partial<Person> = {}): Person => ({
  role: 'listener',
  hand: null,
  invitedBy: null,
  muted: false,
  stageApp: true,
  moderator: false,
  owner: false,
  perms: 0,
  rank: 0,
  timedOut: false,
  bot: false,
  ...over,
})

const room = (over: Partial<Room> = {}): Room => ({
  order: 'instance',
  transport: 'mesh',
  mode: 'stage',
  camera: true,
  screen: true,
  hands: true,
  botsListen: false,
  autoEndMin: 10,
  userLimit: 0,
  caps: { speakers: 25, listeners: 600, hands: 200, room: 100 },
  capacity: null,
  live: false,
  topic: null,
  sid: null,
  spotlight: [],
  emptySince: null,
  emptyAt: null,
  reserveVideo: false,
  people: {},
  mutes: {},
  blocks: {},
  handCooldown: {},
  ...over,
})

describe('shared stage controls', () => {
  test('rank and media gates match hosted and P2P authority', () => {
    expect(canAct('instance', person({ moderator: true }), person(), false)).toBe(true)
    expect(
      canAct('instance', person({ moderator: true }), person({ moderator: true }), false)
    ).toBe(false)
    const r = room({ people: { listener: person({ role: 'listener' }) } })
    expect(maySend(r, 'listener', 'audio')).toBe(false)
    expect(maySend(r, 'missing', 'audio')).toBe(false)
  })

  test('move, mute, leave and reconnect preserve moderator controls', () => {
    let r = room({ people: { mod: person({ moderator: true, role: 'speaker' }), ann: person() } })
    let out = stepStage(r, { t: 'move_up', by: 'mod', to: 'ann' }, 100)
    expect('error' in out).toBe(false)
    if ('error' in out) return
    r = out.room
    expect(r.people.ann.role).toBe('speaker')
    out = stepStage(r, { t: 'mute', by: 'mod', to: 'ann', on: true, span: 'hour' }, 100)
    expect('error' in out).toBe(false)
    if ('error' in out) return
    expect(out.room.people.ann.muted).toBe(true)
    out = stepStage(out.room, { t: 'leave', who: 'ann' }, 100)
    expect('error' in out).toBe(false)
    if ('error' in out) return
    out = stepStage(
      out.room,
      { t: 'join', who: 'ann', stageApp: true, moderator: false, rank: 0 },
      101
    )
    expect('error' in out).toBe(false)
    if ('error' in out) return
    expect(out.room.people.ann.muted).toBe(true)
  })

  test('invite and move up enforce the same rank and owner protection as other moderator actions', () => {
    const owner = person({ owner: true, moderator: true, role: 'listener', perms: 1 })
    const junior = person({ moderator: true, role: 'listener', perms: 1 })
    const senior = person({ moderator: true, role: 'speaker', perms: 3 })
    const audience = person()
    const r = room({
      people: { owner, junior, senior, audience },
    })
    expect(stepStage(r, { t: 'invite', by: 'junior', to: 'owner' }, 100)).toEqual({
      error: "You can't do that to this person",
    })
    expect(stepStage(r, { t: 'move_up', by: 'junior', to: 'senior' }, 100)).toEqual({
      error: "You can't do that to this person",
    })
    const moved = stepStage(r, { t: 'move_up', by: 'senior', to: 'audience' }, 100)
    expect('error' in moved).toBe(false)
    if ('error' in moved) return
    expect(moved.room.people.audience.role).toBe('speaker')
  })

  test('capacity and best-effort video preserve audio headroom', () => {
    expect(
      stageCapacity({
        freeStreams: 2000,
        reserve: 50,
        lastN: 3,
        videoTiles: 0,
        speakers: 25,
        listenersMax: 600,
        userLimit: 0,
      })
    ).toBe(600)
    expect(
      videoAllocation({ freeStreams: 2000, reserve: 50, lastN: 3, participants: 630, tiles: 4 })
    ).toEqual({ perTile: [30, 0, 0, 0], paused: 600, allTiles: 0 })
    expect(
      copyBudget(2000, 50, [
        { id: 'stage', reserved: 1890, video: { participants: 630, tiles: 4 } },
      ])
    ).toMatchObject({
      free: 60,
      headroom: 30,
      tiles: { stage: [30, 0, 0, 0] },
    })
  })

  test('capacity handles a zero-cost transport without dividing by zero', () => {
    expect(
      stageCapacity({
        freeStreams: 0,
        reserve: 0,
        lastN: 0,
        videoTiles: 0,
        speakers: 0,
        listenersMax: 42,
        userLimit: 0,
      })
    ).toBe(42)
    expect(
      stageCapacity({
        freeStreams: 0,
        reserve: 0,
        lastN: 0,
        videoTiles: 0,
        speakers: 0,
        listenersMax: 0,
        userLimit: 0,
      })
    ).toBe(0)
  })
})

describe('P2P stage records', () => {
  const base = (over: Partial<StageRecord> = {}): StageRecord => ({
    id: 'r',
    sid: 's1',
    v: 1,
    n: 1,
    at: 100,
    kind: 'start',
    by: 'mod',
    ap: [],
    ...over,
  })
  const ctx = {
    now: 100,
    skewMs: 300_000,
    positionHeld: () => true,
    memberNow: () => true,
    moderatorAt: () => true,
    canActAt: () => true,
    moderatorNow: (ik: string) => ik === 'mod',
    deviceLive: () => true,
    presentIn: () => ['mod'],
  }

  test('invalid records never wait for a missing ACL position', () => {
    expect(validRecord(base({ by: 'gone' }), { ...ctx, memberNow: () => false })).toBe('invalid')
    expect(validRecord(base({ ap: ['missing'] }), { ...ctx, positionHeld: () => false })).toBe(
      'pending'
    )
  })

  test('presence liveness uses arrival and rejects stale relays', () => {
    expect(
      livePresence(
        [
          { ik: 'mod', sid: 's1', n: 950, arrival: 950, direct: true },
          { ik: 'old', sid: 's1', n: 700, arrival: 990, direct: false },
        ],
        's1',
        1000,
        100,
        30
      )
    ).toEqual(['mod'])
  })

  test('a concurrent end tombstone prevents a session from returning', () => {
    const ended = base({ id: 'end', kind: 'end', v: 0, n: 2, by: 'mod' })
    const state = reduceP2p([base(), ended], [], ctx)
    expect(state.sid).toBeNull()
    expect(state.status).toBe('none')
  })
})
