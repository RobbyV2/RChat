import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { ed25519 } from '@noble/curves/ed25519.js'
import { hex, unhex } from '../e2ee/bytes'
import {
  callSigInput,
  emptyCall,
  joinFrom,
  noteOffer,
  parseCallFrame,
  wireFrame,
  reduce,
  signCall,
  valid,
  type CallBody,
  type CallFrame,
  type CallView,
} from '../e2ee/call_frames'
import { defaultChoice, onOffer } from '../e2ee/call_mode'
import { dmCalls, type DmCallView } from '../e2ee/dm_call'
import { frameKeyBytes, callSecret, type CallMls } from '../e2ee/frame_keys'
import { flush } from '../clock'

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
  return { sk, pub: ed25519.getPublicKey(sk), sign: async (m: Uint8Array) => ed25519.sign(m, sk) }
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
      expect(hex(ed25519.sign(input, unhex(v17.in.device_sk)!))).toBe(v17.out.frames[i].sig)
      expect(
        ed25519.verify(unhex(v17.out.frames[i].sig)!, input, unhex(v17.out.signature_pub)!)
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

// Two devices' call controllers wired through a relay that hands each frame to the other side.
const pair = (wire: (from: 'alice' | 'bob', f: CallFrame) => CallFrame | null = (_, f) => f) => {
  const shown: Record<string, DmCallView | null> = { alice: null, bob: null }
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
    callKeys: async (_g, scope, callId, asks) =>
      Promise.all(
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
      ),
  })
  const sides: Record<'alice' | 'bob', ReturnType<typeof dmCalls>> = {} as never
  const make = (who: typeof ALICE, peer: 'alice' | 'bob') =>
    dmCalls({
      me: { username: who.username, device: who.device },
      mls: mls(who),
      devices: async u => [
        { username: u, device: u === 'alice' ? ALICE.device : BOB.device, approved: true },
      ],
      signerOf: async (u, d) =>
        d === ALICE.device ? ALICE.pub : d === BOB.device ? BOB.pub : null,
      send: (_scope, f) => {
        const out = wire(who.username as 'alice' | 'bob', f)
        if (out) void sides[peer].receive(7, who.username, who.username, who.device, out)
        return true
      },
      group: async () => 'aa'.repeat(16),
      onEpoch: () => () => {},
      ever: () => false,
      now: () => T,
      wait: () => flush(),
      show: v => (shown[who.username] = v),
      seen: new Map(),
    })
  sides.alice = make(ALICE, 'bob')
  sides.bob = make(BOB, 'alice')
  return { ...sides, shown }
}
const settle = async () => {
  for (let i = 0; i < 30; i++) await flush()
}

describe('DM calls', () => {
  test('dm_plain_offer_is_signed_and_answered_without_prompt', async () => {
    const p = pair()
    const placed = await p.alice.place(7, 'bob', 'plain')
    expect(placed.keys).toBeNull()
    await placed.sendOffer()
    await settle()
    expect(p.shown.bob).toMatchObject({ mode: 'plain', ring: 'ring_plain' })
    const a = await p.bob.answer(7)
    expect(a.keys).toBeNull()
    await a.sendAnswer()
    await settle()
    expect(p.shown.bob).toMatchObject({ mode: 'plain', ring: null })
    expect(p.shown.alice).toMatchObject({ mode: 'plain' })
  })

  test('an encrypted offer gives both sides keys, and a rekey moves both', async () => {
    const p = pair()
    const placed = await p.alice.place(7, 'bob', 'encrypted')
    expect(placed.keys).not.toBeNull()
    await placed.sendOffer()
    await settle()
    expect(p.shown.bob).toMatchObject({ mode: 'e2ee', ring: 'ring_encrypted' })
    const a = await p.bob.answer(7)
    await a.sendAnswer()
    await settle()
    const sender = placed.keys!.forSender('audio')
    const k0 = sender.current()
    expect(await p.alice.rekey()).toBe(true)
    await settle()
    expect(sender.current().id).not.toBe(k0.id)
    expect(await p.alice.rekey()).toBe(false)
    const bobKeys = a.keys!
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
})
