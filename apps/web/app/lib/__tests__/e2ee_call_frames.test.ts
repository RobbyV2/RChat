import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { hybrid } from './fixtures/hybrid_keys'
import { hex, unhex } from '../e2ee/bytes'
import {
  acked,
  callSigInput,
  emptyCall,
  expirePlain,
  joinFrom,
  livePlain,
  moveTo,
  noteOffer,
  parseCallFrame,
  wireFrame,
  reduce,
  returnTarget,
  signCall,
  soloMove,
  valid,
  HEARTBEAT_MS,
  LIVE_MS,
  type CallBody,
  type CallFrame,
  type CallState,
  type CallView,
} from '../e2ee/call_frames'
import { defaultChoice, onOffer } from '../e2ee/call_mode'
import { CANT_JOIN, dmCalls, type DmCallView } from '../e2ee/dm_call'
import type { CallMls } from '../e2ee/frame_keys'
import { callSecret, frameKeyBytes } from './helpers/call_keys'
import type { CallLinks } from '../rtc'
import { flush, ManualTime } from '../clock'

const v17 = JSON.parse(
  readFileSync(
    join(
      fileURLToPath(new URL('.', import.meta.url)),
      '../../../../../crates/e2ee/tests/vectors/v17.json'
    ),
    'utf8'
  )
) as {
  in: { device_sk: string; bodies: string[] }
  out: { signature_pub: string; frames: { input: string; sig: string }[] }
}

const keyOf = (n: number) => {
  const sk = new Uint8Array(32).fill(n)
  return { sk, pub: hybrid.getPublicKey(sk), sign: async (m: Uint8Array) => hybrid.sign(m, sk) }
}
const ALICE = { username: 'alice', device: 'a'.repeat(32), ...keyOf(1) }
const BOB = { username: 'bob', device: 'b'.repeat(32), ...keyOf(2) }
const MALLORY = { username: 'bob', device: 'c'.repeat(32), ...keyOf(3) }
const CALL = 'ab'.repeat(16)
const NONCE = 'cd'.repeat(16)
const T = 1_700_000_000_000

const view = (over: Partial<CallView> = {}): CallView => ({
  participants: [
    { username: 'alice', device: ALICE.device, approved: true },
    { username: 'bob', device: BOB.device, approved: true },
    { username: 'bob', device: MALLORY.device, approved: false },
  ],
  me: { username: 'bob', device: BOB.device },
  dm: { id: 7, peer: 'alice' },
  scope: 'd:7',
  callId: null,
  now: T,
  seenOffers: new Map(),
  ...over,
})

const frame = (
  who: typeof ALICE,
  kind: CallBody['kind'],
  extra: Record<string, unknown> = {},
  seq = 0,
  ts = T
) =>
  signCall(
    { v: 1, kind, call_id: CALL, scope: 'd:7', device: who.device, ts, seq, ...extra },
    who.sign
  )
const offer = (mode: 'e2ee' | 'plain', ts = T, nonce = NONCE) =>
  frame(ALICE, 'offer', { mode, dm_id: 7, to: 'bob', nonce, exp: ts + 60_000 }, 0, ts)

describe('call frames', () => {
  test('sign as recorded in V17', () => {
    v17.in.bodies.forEach((body, i) => {
      const input = callSigInput(body)
      expect(hex(input)).toBe(v17.out.frames[i].input)
      expect(hex(hybrid.sign(input, unhex(v17.in.device_sk)!))).toBe(v17.out.frames[i].sig)
      expect(
        hybrid.verify(unhex(v17.out.frames[i].sig)!, input, unhex(v17.out.signature_pub)!)
      ).toBe(true)
    })
  })

  test('a fresh signed offer is valid either way of 5 minutes, and only once per device', async () => {
    const v = view()
    expect(valid(await offer('e2ee'), ALICE.pub, v)?.mode).toBe('e2ee')
    expect(valid(await offer('plain', T - 299_000), ALICE.pub, v)?.mode).toBe('plain')
    expect(valid(await offer('plain', T + 299_000), ALICE.pub, v)).not.toBeNull()
    expect(valid(await offer('plain', T - 301_000), ALICE.pub, v)).toBeNull()
    expect(valid(await offer('plain', T + 301_000), ALICE.pub, v)).toBeNull()
    const b = valid(await offer('e2ee'), ALICE.pub, v)!
    noteOffer(v.seenOffers, b, T)
    expect(valid(await offer('e2ee'), ALICE.pub, v)).toBeNull()
    expect(valid(await offer('e2ee', T, 'ef'.repeat(16)), ALICE.pub, v)).toBeNull()
  })

  test('the own live record lets a kept offer in at any age', async () => {
    const old = await offer('e2ee', T - 3_600_000)
    expect(valid(old, ALICE.pub, view())).toBeNull()
    const record = { call_id: CALL, dm_id: 7, until: T + 60_000 }
    expect(valid(old, ALICE.pub, view({ liveRecord: record }))).not.toBeNull()
    expect(valid(old, ALICE.pub, view({ liveRecord: { ...record, dm_id: 8 } }))).toBeNull()
  })

  test('a wrong signer, another DM, another receiver or a non-participant is refused', async () => {
    const f = await offer('e2ee')
    expect(valid(f, BOB.pub, view())).toBeNull()
    expect(valid(f, null, view())).toBeNull()
    expect(valid(f, ALICE.pub, view({ dm: { id: 8, peer: 'alice' } }))).toBeNull()
    expect(
      valid(f, ALICE.pub, view({ me: { username: 'carol', device: 'd'.repeat(32) } }))
    ).toBeNull()
    expect(valid(f, ALICE.pub, view({ participants: [] }))).toBeNull()
    expect(valid({ ...f, body: f.body.replace('e2ee', 'plain') }, ALICE.pub, view())).toBeNull()
  })

  test('plain and ack_plain need an approved device; other kinds take an unapproved one', async () => {
    const v = view({ callId: CALL })
    expect(
      valid(await frame(MALLORY, 'plain', { reason: 'chosen', mode_seq: 0 }), MALLORY.pub, v)
    ).toBeNull()
    expect(
      valid(
        await frame(MALLORY, 'ack_plain', { plain_device: ALICE.device, plain_seq: 1 }),
        MALLORY.pub,
        v
      )
    ).toBeNull()
    expect(valid(await frame(MALLORY, 'rekey', { mode_seq: 1 }), MALLORY.pub, v)).not.toBeNull()
    expect(
      valid(await frame(BOB, 'plain', { reason: 'chosen', mode_seq: 0 }), BOB.pub, v)
    ).not.toBeNull()
  })

  test('mode_seq_at_or_above_2_31_refused, and an answer needs an offer this device sent', async () => {
    const v = view({ callId: CALL, me: { username: 'alice', device: ALICE.device } })
    expect(valid(await frame(BOB, 'encrypted', { mode_seq: 2 ** 31 }), BOB.pub, v)).toBeNull()
    expect(
      valid(await frame(BOB, 'encrypted', { mode_seq: 2 ** 31 - 1 }), BOB.pub, v)
    ).not.toBeNull()
    const answer = await frame(BOB, 'answer', {
      mode: 'e2ee',
      dm_id: 7,
      to: 'alice',
      offer_nonce: NONCE,
    })
    expect(valid(answer, BOB.pub, v)).toBeNull()
    expect(valid(answer, BOB.pub, { ...v, sent: new Set([NONCE]) })).not.toBeNull()
  })

  test('a frame of another call, or a stale heartbeat, is refused', async () => {
    const v = view({ callId: 'ee'.repeat(16) })
    expect(valid(await frame(BOB, 'rekey', { mode_seq: 1 }), BOB.pub, v)).toBeNull()
    const w = view({ callId: CALL })
    expect(valid(await frame(BOB, 'heartbeat', {}, 1, T - 31_000), BOB.pub, w)).toBeNull()
    expect(valid(await frame(BOB, 'heartbeat', {}, 1, T - 29_000), BOB.pub, w)).not.toBeNull()
  })

  test('late lower mode_seq changes nothing, rekey once a minute, encrypted waits for unsupported', async () => {
    const v = view({ callId: CALL })
    const at = async (
      who: typeof ALICE,
      kind: CallBody['kind'],
      extra: Record<string, unknown>,
      seq: number,
      ts = T
    ) => valid(await frame(who, kind, extra, seq, ts), who.pub, v)!
    let s = emptyCall(CALL)
    s = reduce(s, await at(ALICE, 'encrypted', { mode_seq: 3 }, 1), v)
    expect(s.modeSeq).toBe(3)
    s = reduce(s, await at(BOB, 'encrypted', { mode_seq: 2 }, 1), v)
    expect(s.modeSeq).toBe(3)
    s = reduce(s, await at(ALICE, 'rekey', { mode_seq: 4 }, 2), v)
    expect(s.modeSeq).toBe(4)
    s = reduce(s, await at(ALICE, 'rekey', { mode_seq: 5 }, 3, T + 30_000), v)
    expect(s.modeSeq).toBe(4)
    s = reduce(s, await at(ALICE, 'rekey', { mode_seq: 5 }, 4, T + 61_000), v)
    expect(s.modeSeq).toBe(5)
    expect(reduce(s, await at(ALICE, 'rekey', { mode_seq: 9 }, 2, T + 200_000), v)).toBe(s)
    s = reduce(s, await at(BOB, 'plain', { reason: 'unsupported', mode_seq: 5 }, 2), v)
    expect(s.mode).toBe('plain')
    expect(reduce(s, await at(ALICE, 'encrypted', { mode_seq: 6 }, 5), v).modeSeq).toBe(5)
  })

  test('member_state_cannot_strand_joiner: a state raises a joiner only through its proof', async () => {
    const v = view({ callId: CALL, me: { username: 'carol', device: 'e'.repeat(32) } })
    const kept = [{ frame: await frame(ALICE, 'encrypted', { mode_seq: 2 }, 1), pub: ALICE.pub }]
    const proof = await frame(ALICE, 'rekey', { mode_seq: 3 }, 2)
    const good = await frame(BOB, 'state', { mode_seq: 3, mode: 'e2ee', proof }, 1)
    const jump = await frame(BOB, 'state', { mode_seq: 40, mode: 'e2ee', proof: null }, 2)
    const s = joinFrom(
      kept,
      [
        { frame: jump, pub: BOB.pub, proofPub: null },
        { frame: good, pub: BOB.pub, proofPub: ALICE.pub },
      ],
      v
    )
    expect(s.modeSeq).toBe(3)
    expect(joinFrom(kept, [{ frame: jump, pub: BOB.pub, proofPub: null }], v).modeSeq).toBe(2)
  })

  test('parses relayed frames and how an offer rings', async () => {
    expect(parseCallFrame({ body: { b: 1, a: 'x' }, sig: 'x', more: 1 })).toEqual({
      body: '{"a":"x","b":1}',
      sig: 'x',
    })
    expect(parseCallFrame({ body: '{}', sig: 'x' })).toBeNull()
    expect(parseCallFrame({ body: { a: 1.5 }, sig: 'x' })).toBeNull()
    const f = await offer('e2ee')
    const relayed = parseCallFrame(JSON.parse(JSON.stringify(wireFrame(f))))!
    expect(valid(relayed, ALICE.pub, view())).not.toBeNull()
    const b = valid(await offer('plain'), ALICE.pub, view())
    expect(onOffer(b, true, { hasGroup: true, ever: true })).toBe('ring_plain')
    expect(onOffer(null, true, { hasGroup: true, ever: false })).toBe('ask_unverified')
    expect(onOffer(null, true, { hasGroup: false, ever: true })).toBe('ask_unverified')
    expect(onOffer(null, true, { hasGroup: false, ever: false })).toBe('legacy')
    expect(defaultChoice(undefined)).toBe('encrypted')
    expect(defaultChoice({ encrypt: false, ever: true })).toBe('plain')
  })
})

describe('plain mode', () => {
  const v = view({ callId: CALL })
  const at = async (
    who: typeof ALICE,
    kind: CallBody['kind'],
    extra: Record<string, unknown>,
    seq: number,
    ts = T,
    w = v
  ) => valid(await frame(who, kind, extra, seq, ts), who.pub, w)!
  const plainAt = (who: typeof ALICE, seq: number, reason = 'unsupported', ts = T, w = v) =>
    at(who, 'plain', { reason, mode_seq: 0 }, seq, ts, w)
  const ackAt = (who: typeof ALICE, of: typeof ALICE, plainSeq: number, seq: number) =>
    at(who, 'ack_plain', { plain_device: of.device, plain_seq: plainSeq }, seq)

  test('consent, acks for the current plain only, heartbeats, and the end of the mode', async () => {
    let s = reduce(emptyCall(CALL), await plainAt(BOB, 1), v)
    expect(s.mode).toBe('plain')
    expect([...livePlain(s, T).keys()]).toEqual([BOB.device])
    expect(acked(s, BOB.device, ALICE.device)).toBe(false)
    s = reduce(s, await ackAt(ALICE, BOB, 9, 1), v)
    expect(acked(s, BOB.device, ALICE.device)).toBe(false)
    s = reduce(s, await ackAt(ALICE, BOB, 1, 2), v)
    expect(acked(s, BOB.device, ALICE.device)).toBe(true)
    const later = view({ callId: CALL, now: T + 20_000 })
    s = reduce(s, await at(BOB, 'heartbeat', {}, 2, T + 20_000, later), later)
    expect(livePlain(s, T + 45_000).size).toBe(1)
    expect(expirePlain(s, T + 45_000, () => true).ended).toEqual([])
    expect(expirePlain(s, T + 45_000, d => d !== BOB.device).ended).toEqual([BOB.device])
    const { state, ended } = expirePlain(s, T + 20_000 + LIVE_MS + 1, () => true)
    expect(ended).toEqual([BOB.device])
    expect(state.plain.size).toBe(0)
    expect(state.acks.size).toBe(0)
  })

  test('a second plain needs a new ack, and two plain participants each need theirs', async () => {
    let s = reduce(emptyCall(CALL), await plainAt(BOB, 1), v)
    s = reduce(s, await ackAt(ALICE, BOB, 1, 1), v)
    s = reduce(s, await plainAt(BOB, 2, 'chosen'), v)
    expect(s.plain.get(BOB.device)).toMatchObject({ reason: 'chosen', seq: 2 })
    expect(acked(s, BOB.device, ALICE.device)).toBe(false)
    s = reduce(s, await ackAt(ALICE, BOB, 2, 2), v)
    s = reduce(s, await plainAt(ALICE, 3, 'chosen'), v)
    expect(livePlain(s, T).size).toBe(2)
    expect(acked(s, ALICE.device, BOB.device)).toBe(false)
    expect(acked(s, BOB.device, ALICE.device)).toBe(true)
  })

  test('a device is plain only from its own plain and a live heartbeat; kept plain stays valid', async () => {
    const late = view({ callId: CALL, now: T + 3_600_000 })
    const old = await frame(BOB, 'plain', { reason: 'unsupported', mode_seq: 0 }, 1)
    const ack = await frame(ALICE, 'ack_plain', { plain_device: BOB.device, plain_seq: 1 }, 1)
    expect(valid(old, BOB.pub, late)).not.toBeNull()
    expect(valid(ack, ALICE.pub, late)).not.toBeNull()
    let s = joinFrom(
      [
        { frame: old, pub: BOB.pub },
        { frame: ack, pub: ALICE.pub },
      ],
      [],
      late
    )
    expect(s.plain.has(BOB.device)).toBe(true)
    expect(livePlain(s, late.now).size).toBe(0)
    const beat = await frame(BOB, 'heartbeat', {}, 2, late.now - 10_000)
    s = reduce(s, valid(beat, BOB.pub, late)!, late)
    expect(livePlain(s, late.now).size).toBe(1)
    const claim = await frame(ALICE, 'state', { mode_seq: 0, mode: 'plain', proof: null }, 2)
    expect(livePlain(reduce(emptyCall(CALL), valid(claim, ALICE.pub, v)!, v), T).size).toBe(0)
  })

  test('replayed_heartbeat_never_revives', async () => {
    const beat = await frame(BOB, 'heartbeat', {}, 2, T)
    let s = reduce(emptyCall(CALL), await plainAt(BOB, 1), v)
    s = reduce(s, valid(beat, BOB.pub, v)!, v)
    s = expirePlain(s, T + LIVE_MS + 1, () => true).state
    const again = view({ callId: CALL, now: T + LIVE_MS + 1 })
    expect(valid(beat, BOB.pub, again)).toBeNull()
    expect(reduce(s, valid(beat, BOB.pub, v)!, again)).toBe(s)
    expect(livePlain(s, again.now).size).toBe(0)
  })

  test('encrypted_ends_chosen_plain_mode, from either side, and waits while unsupported is live', async () => {
    let s = reduce(emptyCall(CALL), await plainAt(BOB, 1, 'chosen'), v)
    s = reduce(s, await ackAt(ALICE, BOB, 1, 1), v)
    const fromBob = reduce(s, await at(BOB, 'encrypted', { mode_seq: 1 }, 2), v)
    const fromAlice = reduce(s, await at(ALICE, 'encrypted', { mode_seq: 1 }, 2), v)
    for (const x of [fromBob, fromAlice]) {
      expect(x.mode).toBe('e2ee')
      expect(x.modeSeq).toBe(1)
      expect(x.plain.size).toBe(0)
      expect(x.acks.size).toBe(0)
    }
    const u = reduce(emptyCall(CALL), await plainAt(BOB, 1), v)
    const refused = reduce(u, await at(ALICE, 'encrypted', { mode_seq: 1 }, 1), v)
    expect(refused.modeSeq).toBe(0)
    expect(refused.plain.size).toBe(1)
    expect(returnTarget(refused)).toBe(2)
  })

  test('return_target_converges whether or not changes were accepted', async () => {
    const frames = [
      await at(ALICE, 'encrypted', { mode_seq: 3 }, 1),
      await at(ALICE, 'rekey', { mode_seq: 4 }, 2),
      await at(ALICE, 'rekey', { mode_seq: 6 }, 3, T + 10_000),
      await plainAt(BOB, 1),
      await at(ALICE, 'encrypted', { mode_seq: 7 }, 4),
    ]
    const walk = (order: typeof frames) =>
      order.reduce<CallState>((s, b) => reduce(s, b, v), emptyCall(CALL))
    const a = walk(frames)
    const b = walk([frames[3], frames[0], frames[1], frames[2], frames[4]])
    expect(a.modeSeq).toBe(4)
    expect(returnTarget(a)).toBe(8)
    expect(returnTarget(b)).toBe(8)
    expect(returnTarget(moveTo(a, 8))).toBe(9)
    expect(moveTo(a, 8)).toMatchObject({ modeSeq: 8, mode: 'e2ee' })
    expect(moveTo(a, 3)).toBe(a)
  })

  test('solo_move_only_with_connected_socket', () => {
    expect(soloMove(null, T)).toBe(false)
    expect(soloMove(T - LIVE_MS + 1, T)).toBe(false)
    expect(soloMove(T - LIVE_MS, T)).toBe(true)
  })
})

// Two devices' call controllers wired through a relay that hands each frame to the other side.
const pair = (
  wire: (from: 'alice' | 'bob', f: CallFrame) => CallFrame | null = (_, f) => f,
  opts: {
    time?: ManualTime
    supported?: Partial<Record<'alice' | 'bob', boolean>>
    require?: Partial<Record<'alice' | 'bob', boolean>>
    connected?: number | null
    group?: (dm: number, create: boolean) => Promise<string | null>
    beforeDevices?: () => Promise<void>
    beforeKeys?: () => Promise<void>
  } = {}
) => {
  const time = opts.time ?? new ManualTime(T)
  const shown: Record<string, DmCallView | null> = { alice: null, bob: null }
  const links: Record<string, CallLinks[]> = { alice: [], bob: [] }
  const mls = (who: typeof ALICE): CallMls & { sign(m: Uint8Array): Promise<Uint8Array> } => ({
    sign: who.sign,
    callWatch: async () => {},
    callState: async () => ({
      epoch: 4,
      leaf: who === ALICE ? 0 : 1,
      epochs: [
        {
          epoch: 4,
          leaves: [
            { leaf: 0, username: 'alice' },
            { leaf: 1, username: 'bob' },
          ],
        },
      ],
    }),
    callKeys: async (_g, scope, callId, asks) => {
      await opts.beforeKeys?.()
      return Promise.all(
        asks.map(a =>
          crypto.subtle.importKey(
            'raw',
            frameKeyBytes(
              callSecret(new Uint8Array(32).fill(4), scope, unhex(callId)!, a.modeSeq),
              a.leaf,
              a.source,
              a.instance
            ),
            'AES-GCM',
            false,
            [a.use]
          )
        )
      )
    },
  })
  const sides: Record<'alice' | 'bob', ReturnType<typeof dmCalls>> = {} as never
  const make = (who: typeof ALICE, peer: 'alice' | 'bob') =>
    dmCalls({
      me: { username: who.username, device: who.device },
      mls: mls(who),
      devices: async u => {
        await opts.beforeDevices?.()
        return [{ username: u, device: u === 'alice' ? ALICE.device : BOB.device, approved: true }]
      },
      signerOf: async (u, d) =>
        d === ALICE.device ? ALICE.pub : d === BOB.device ? BOB.pub : null,
      send: (_scope, f) => {
        const out = wire(who.username as 'alice' | 'bob', f)
        if (out) void sides[peer].receive(7, who.username, who.username, who.device, out)
        return true
      },
      group: opts.group ?? (async () => 'aa'.repeat(16)),
      onEpoch: () => () => {},
      ever: () => false,
      now: () => time.now(),
      wait: () => flush(),
      show: v => (shown[who.username] = v),
      seen: new Map(),
      supported: () => opts.supported?.[who.username as 'alice' | 'bob'] ?? true,
      requireEncrypted: () => opts.require?.[who.username as 'alice' | 'bob'] ?? false,
      links: (_dm, l) => links[who.username].push(l),
      every: (ms, fn) => time.every(ms, fn),
      connectedSince: () => (opts.connected === undefined ? T - 60_000 : opts.connected),
    })
  sides.alice = make(ALICE, 'bob')
  sides.bob = make(BOB, 'alice')
  const last = (who: 'alice' | 'bob') => {
    const l = links[who].at(-1)
    return l && { keys: l.keys !== null, plain: l.plain, withheld: l.withheld }
  }
  return { ...sides, shown, links, last, time }
}
const settle = async () => {
  for (let i = 0; i < 30; i++) await flush()
}

describe('DM calls', () => {
  test('a canceled group lookup cannot end a replacement or start it without keys', async () => {
    for (const result of [null, 'aa'.repeat(16)]) {
      let finish!: (gid: string | null) => void
      const p = pair(undefined, {
        group: () => new Promise(resolve => (finish = resolve)),
      })
      const old = p.alice.place(7, 'bob', 'encrypted').then(
        () => true,
        () => false
      )
      await settle()
      const next = await p.alice.place(8, 'bob', 'plain')
      finish(result)
      expect(await old).toBe(false)
      expect(next.links.keys).toBeNull()
      expect(p.shown.alice).toMatchObject({ dm: 8, mode: 'plain' })
      p.alice.end()
      expect(p.time.pending).toBe(0)
    }
  })

  test('failed device or key discovery releases the call and a retry can join', async () => {
    for (const step of ['beforeDevices', 'beforeKeys'] as const) {
      let fail = true
      const p = pair(undefined, {
        [step]: async () => {
          if (fail) throw new Error('Unavailable')
        },
      })
      const started = p.alice.place(7, 'bob', 'encrypted')
      expect(
        await started.then(
          () => true,
          () => false
        )
      ).toBe(false)
      expect(p.shown.alice).toBeNull()
      expect(p.time.pending).toBe(0)
      fail = false
      const retry = await p.alice.place(7, 'bob', 'encrypted')
      expect(retry.links.keys).not.toBeNull()
      p.alice.end()
    }
  })

  test('ending while sender keys are pending never yields a plain offer', async () => {
    let resume!: () => void
    const p = pair(undefined, {
      beforeKeys: () => new Promise<void>(resolve => (resume = resolve)),
    })
    const attempt = p.alice.place(7, 'bob', 'encrypted').then(
      () => true,
      () => false
    )
    await settle()
    expect(p.shown.alice?.waiting).toBe(true)
    p.alice.end()
    resume()
    expect(await attempt).toBe(false)
    expect(p.shown.alice).toBeNull()
    expect(p.time.pending).toBe(0)
  })

  test('a frame for another DM cannot retire a running call', async () => {
    const p = pair()
    const a = await p.alice.place(7, 'bob', 'encrypted')
    const s = a.links.keys!.forSender('audio')
    const original = s.current()
    await p.alice.receive(8, 'bob', 'bob', BOB.device, { body: '{}', sig: '' })
    expect(s.current()).toBe(original)
    expect(p.shown.alice?.dm).toBe(7)
    p.alice.end()
  })

  test('dm_plain_offer_is_signed_and_answered_without_prompt', async () => {
    const p = pair()
    const placed = await p.alice.place(7, 'bob', 'plain')
    expect(placed.links.keys).toBeNull()
    await placed.sendOffer()
    await settle()
    expect(p.shown.bob).toMatchObject({ mode: 'plain', ring: 'ring_plain' })
    const a = await p.bob.answer(7)
    expect(a.links.keys).toBeNull()
    await a.sendAnswer()
    await settle()
    expect(p.shown.bob).toMatchObject({ mode: 'plain', ring: null })
    expect(p.shown.alice).toMatchObject({ mode: 'plain' })
  })

  test('an encrypted offer gives both sides keys, and a rekey moves both', async () => {
    const p = pair()
    const placed = await p.alice.place(7, 'bob', 'encrypted')
    expect(placed.links.keys).not.toBeNull()
    await placed.sendOffer()
    await settle()
    expect(p.shown.bob).toMatchObject({ mode: 'e2ee', ring: 'ring_encrypted' })
    const a = await p.bob.answer(7)
    await a.sendAnswer()
    await settle()
    const sender = placed.links.keys!.forSender('audio')
    const k0 = sender.current()
    expect(await p.alice.rekey()).toBe(true)
    await settle()
    expect(sender.current().id).not.toBe(k0.id)
    expect(await p.alice.rekey()).toBe(false)
    const bobKeys = a.links.keys!
    bobKeys.from('alice').get(sender.current().id, sender.current().instance)
    await settle()
    expect(bobKeys.from('alice').get(sender.current().id, sender.current().instance)).not.toBeNull()
    p.alice.end()
    p.bob.end()
  })

  test('dm_replayed_offer_not_answered as verified', async () => {
    const kept: CallFrame[] = []
    const p = pair((_, f) => (kept.push(f), f))
    const placed = await p.alice.place(7, 'bob', 'encrypted')
    await placed.sendOffer()
    await settle()
    p.bob.end()
    await p.bob.receive(7, 'alice', 'alice', ALICE.device, kept[0])
    await settle()
    expect(p.shown.bob?.ring).toBe('ask_unverified')
    expect(p.shown.bob?.mode).toBe('legacy')
    p.alice.end()
  })

  const call = async (p: ReturnType<typeof pair>, mode: 'encrypted' | 'plain' = 'encrypted') => {
    const placed = await p.alice.place(7, 'bob', mode)
    await placed.sendOffer()
    await settle()
    const a = await p.bob.answer(7)
    await a.sendAnswer()
    await settle()
    return { placed, answered: a }
  }
  const pass = (p: ReturnType<typeof pair>, ms: number) => p.time.pass(ms, () => false, settle)
  const SEALED = { keys: true, plain: [], withheld: [] }

  test('encrypted_from_either_side_after_chosen_plain: consent, plain links, and back', async () => {
    const beats: string[] = []
    const p = pair((from, f) => {
      if (f.body.includes('"heartbeat"')) beats.push(from)
      return f
    })
    await call(p)
    expect(p.shown.alice?.switchTo).toBe('plain')
    expect(await p.alice.switchMode()).toBe(true)
    await settle()
    expect(p.last('alice')).toEqual({ keys: true, plain: ['bob'], withheld: ['bob'] })
    expect(p.last('bob')).toEqual({ keys: true, plain: [], withheld: ['alice'] })
    expect(p.shown.bob).toMatchObject({
      mode: 'plain',
      plainBy: ['alice'],
      ask: { user: 'alice', reason: 'chosen', repeat: false, refused: false },
    })
    await p.bob.consent()
    await settle()
    expect(p.shown.bob?.ask).toBeNull()
    expect(p.last('bob')).toEqual({ keys: true, plain: ['alice'], withheld: [] })
    expect(p.last('alice')).toEqual({ keys: true, plain: ['bob'], withheld: [] })
    await pass(p, 2 * LIVE_MS)
    expect(beats.length).toBe(Math.floor((2 * LIVE_MS) / HEARTBEAT_MS))
    expect(p.shown.bob).toMatchObject({ mode: 'plain', plainBy: ['alice'] })
    expect(p.shown.bob?.switchTo).toBe('encrypted')
    expect(await p.bob.switchMode()).toBe(true)
    await settle()
    expect(p.last('alice')).toEqual(SEALED)
    expect(p.last('bob')).toEqual(SEALED)
    expect(p.shown.alice).toMatchObject({
      mode: 'e2ee',
      plainBy: [],
      again: true,
      switchTo: 'plain',
    })
    const sent = beats.length
    await pass(p, 2 * LIVE_MS)
    expect(beats.length).toBe(sent)
    expect(p.shown.alice?.again).toBe(false)
    p.alice.end()
    p.bob.end()
  })

  test('a browser that cannot encrypt answers plain, and the call returns when its heartbeats stop', async () => {
    let drop = false
    const p = pair((from, f) => (from === 'bob' && drop ? null : f), { supported: { bob: false } })
    const placed = await p.alice.place(7, 'bob', 'encrypted')
    await placed.sendOffer()
    await settle()
    const a = await p.bob.answer(7)
    expect(a.links).toEqual({ keys: null, plain: ['alice'], withheld: ['alice'] })
    await a.sendAnswer()
    await settle()
    expect(p.shown.alice?.ask).toMatchObject({ user: 'bob', reason: 'unsupported' })
    expect(p.shown.alice?.switchTo).toBeNull()
    expect(p.shown.bob).toMatchObject({ mode: 'plain', switchTo: null })
    expect(p.last('alice')).toEqual({ keys: true, plain: [], withheld: ['bob'] })
    await p.alice.consent()
    await settle()
    expect(p.last('alice')).toEqual({ keys: true, plain: ['bob'], withheld: [] })
    expect(p.last('bob')).toEqual({ keys: false, plain: ['alice'], withheld: [] })
    const sender = placed.links.keys!.forSender('audio')
    const before = sender.current().id
    drop = true
    await pass(p, LIVE_MS + 10_000)
    expect(p.shown.alice).toMatchObject({ mode: 'e2ee', plainBy: [], again: true })
    expect(p.last('alice')).toEqual(SEALED)
    await pass(p, 2_000)
    expect(sender.current().id).not.toBe(before)
    p.alice.end()
    p.bob.end()
  })

  test('after a suspend, a plain side refreshes its record before the other checks it', async () => {
    for (const refresh of [true, false]) {
      const p = pair(undefined, { supported: { bob: false } })
      const placed = await p.alice.place(7, 'bob', 'encrypted')
      await placed.sendOffer()
      await settle()
      const a = await p.bob.answer(7)
      await a.sendAnswer()
      await settle()
      await p.alice.consent()
      await settle()
      expect(p.shown.alice).toMatchObject({ plainBy: ['bob'] })
      // Both devices slept for 10 minutes: the clock moved, no timer ran.
      p.time.set(p.time.now() + 600_000)
      if (refresh) await p.bob.resume()
      await settle()
      await p.alice.resume()
      await settle()
      expect(p.shown.alice).toMatchObject(
        refresh ? { plainBy: ['bob'], again: false } : { plainBy: [], again: true }
      )
      p.alice.end()
      p.bob.end()
    }
  })

  test('Require encrypted calls refuses the fallback on either side', async () => {
    const p = pair(undefined, { require: { bob: true } })
    await call(p)
    expect(p.shown.bob?.switchTo).toBeNull()
    await p.alice.switchMode()
    await settle()
    expect(p.shown.bob?.ask).toMatchObject({ refused: true })
    await p.bob.consent()
    await settle()
    expect(p.last('bob')).toEqual({ keys: true, plain: [], withheld: ['alice'] })
    expect(p.last('alice')).toEqual({ keys: true, plain: ['bob'], withheld: ['bob'] })
    p.alice.end()
    p.bob.end()
    const q = pair(undefined, { supported: { bob: false }, require: { bob: true } })
    const placed = await q.alice.place(7, 'bob', 'encrypted')
    await placed.sendOffer()
    await settle()
    const refusal = (e: unknown) => (e instanceof Error ? e.message : null)
    expect(await q.bob.answer(7).then(() => null, refusal)).toBe(CANT_JOIN)
    expect(await q.bob.place(7, 'alice', 'encrypted').then(() => null, refusal)).toBe(CANT_JOIN)
    q.alice.end()
  })

  test('a repeat plain from the same person is acked without asking again', async () => {
    const p = pair()
    await call(p)
    await p.alice.switchMode()
    await settle()
    await p.bob.consent()
    await settle()
    await p.alice.switchMode()
    await settle()
    expect(p.last('bob')).toEqual(SEALED)
    expect(p.shown.alice?.switchTo).toBe('plain')
    await p.alice.switchMode()
    await settle()
    expect(p.shown.bob?.ask).toMatchObject({ repeat: true })
    expect(p.last('bob')).toEqual({ keys: true, plain: ['alice'], withheld: [] })
    expect(p.last('alice')).toEqual({ keys: true, plain: ['bob'], withheld: [] })
    await p.bob.consent()
    expect(p.shown.bob?.ask).toBeNull()
    p.alice.end()
    p.bob.end()
  })

  test('an upgrade makes keys on both sides of a plain call', async () => {
    const p = pair()
    await call(p, 'plain')
    expect(p.shown.alice).toMatchObject({ mode: 'plain', switchTo: 'encrypted', plainBy: [] })
    expect(p.shown.bob?.switchTo).toBe('encrypted')
    expect(await p.alice.switchMode()).toBe(true)
    await settle()
    expect(p.last('alice')).toEqual(SEALED)
    expect(p.last('bob')).toEqual(SEALED)
    expect(p.shown.alice).toMatchObject({ mode: 'e2ee', switchTo: 'plain' })
    expect(p.shown.bob).toMatchObject({ mode: 'e2ee', switchTo: 'plain' })
    p.alice.end()
    p.bob.end()
  })
})
