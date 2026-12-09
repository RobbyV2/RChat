import { expect, test } from 'bun:test'
import { hybrid } from './fixtures/hybrid_keys'
import { b64u, unb64u } from '../e2ee/bytes'
import {
  ENVELOPE_MAX,
  bucket,
  cleanText,
  decodeEnvelope,
  encodeEnvelope,
  encodedFits,
  marks,
  open,
  seal,
  type AadFields,
  type Inner,
  type Seen,
} from '../e2ee/envelope'

const seed = new Uint8Array(32).fill(0x33)
const signer = { pub: hybrid.getPublicKey(seed), username: 'alice', device: '0a'.repeat(16) }
const sign = async (m: Uint8Array) => hybrid.sign(m, seed)
const root = new Uint8Array(32).fill(1)
const GROUP = '61'.repeat(16)

const place = (over: Partial<AadFields> = {}): AadFields => ({
  group: GROUP,
  epoch: 7,
  leaf: 3,
  timer: 0,
  window: 0,
  row: 1,
  scope: 'c:42',
  threadRoot: 0,
  target: 0,
  ...over,
})

const message = (over: Record<string, unknown> = {}): Inner => ({
  v: 1,
  k: 'msg',
  id: 'ab'.repeat(16),
  ts: 1_700_000_000_000,
  from: { u: 'alice', d: '0a'.repeat(16) },
  exp: 0,
  fk: b64u(new Uint8Array(32).fill(0x5a)),
  text: 'Hello',
  mentions: [],
  ...over,
})

const sealed = async (
  f: AadFields,
  inner: Inner,
  pad: 'standard' | 'large' | 'off' = 'standard'
) => {
  const out = await seal({ root, f, inner, sign, pad })
  if (!out) throw new Error('did not fit')
  return out
}

const size = (env: string) => decodeEnvelope(unb64u(env)!)!.ciphertext.length - 16

test('a recipient verifies both new commitments and retained messages signed by a hybrid device', async () => {
  const f = place()
  const inner = message()
  const { env, frank } = await sealed(f, inner)
  const read = (commitment: string) => open({ root, env, f, frank: commitment, signer })
  expect(frank).toHaveLength(128)
  expect(await read(frank)).toMatchObject({ ok: true, inner })
  expect(
    await read('d05e88fb3cbc6a36687d858748e6c562a1bd06c8bb4b3d77ddea46fa0d24752b')
  ).toMatchObject({ ok: true, inner })
  expect(await read(frank.slice(0, 64))).toEqual({ ok: false, reason: 'frank' })
})

test('padding takes the smallest bucket of the setting that fits', async () => {
  expect([0, 256, 257, 1_024, 4_097, 16_385].map(n => bucket('standard', n))).toEqual([
    256, 256, 1_024, 1_024, 16_384, 65_536,
  ])
  expect([1, 4_096, 4_097, 16_385].map(n => bucket('large', n))).toEqual([
    4_096, 4_096, 16_384, 65_536,
  ])
  expect([281, 288, 65_536].map(n => bucket('off', n))).toEqual([288, 288, 65_536])
  for (const pad of ['standard', 'large', 'off'] as const)
    expect(bucket(pad, ENVELOPE_MAX + 1)).toBeNull()

  // A hybrid signature alone passes 1 KiB, so a short message takes the 4 KiB bucket.
  expect(size((await sealed(place(), message())).env)).toBe(4_096)
  expect(size((await sealed(place(), message({ text: 'x'.repeat(900) }))).env)).toBe(16_384)
  expect(size((await sealed(place(), message(), 'large')).env)).toBe(4_096)
  expect(size((await sealed(place(), message(), 'off')).env) % 16).toBe(0)
})

test('reactions, votes and poll closes take the smallest bucket that holds them', async () => {
  const react = {
    ...message({ k: 'react', emoji: '\u{1F44D}' }),
    text: undefined,
    mentions: undefined,
  }
  const vote = { ...react, k: 'vote', emoji: undefined, choices: [{ option: 1, value: 1 }] }
  const close = { ...react, k: 'poll_close', emoji: undefined }
  const rows = [
    [3, react],
    [4, vote],
    [5, close],
  ] as const
  for (const [row, inner] of rows) {
    const f = place({ row, target: 1_234 })
    expect(size((await sealed(f, inner)).env)).toBe(4_096)
    expect(size((await sealed(f, inner, 'large')).env)).toBe(4_096)
  }
})

test('what is sealed opens in its place and nowhere else', async () => {
  const f = place({ threadRoot: 900 })
  const inner = message()
  const { env, frank } = await sealed(f, inner)
  expect(await open({ root, env, f, frank, signer })).toMatchObject({ ok: true, inner })
  for (const over of [{ scope: 'c:43' }, { row: 2 }, { target: 5 }, { threadRoot: 901 }] as const)
    expect(
      await open({ root, env, f: place({ threadRoot: 900, ...over }), frank, signer })
    ).toEqual({
      ok: false,
      reason: 'decrypt',
    })
  expect(await open({ root, env, f: { ...f, group: '62'.repeat(16) }, frank, signer })).toEqual({
    ok: false,
    reason: 'group',
  })
  expect(await open({ root, env, f: { ...f, epoch: 8 }, frank, signer })).toEqual({
    ok: false,
    reason: 'epoch',
  })
  expect(await open({ root, env: 'AQ', f, frank, signer })).toEqual({ ok: false, reason: 'group' })
})

test('the timer and the window are bound to the ciphertext', async () => {
  const f = place({ timer: 3_600, window: 5 })
  const { env, frank } = await sealed(f, message({ exp: 3_600 }))
  expect((await open({ root, env, f, frank, signer })).ok).toBe(true)
  for (const over of [{ timer: 300 }, { window: 6 }, { timer: 0, window: 0 }]) {
    expect(await open({ root, env, f: { ...f, ...over }, frank, signer })).toEqual({
      ok: false,
      reason: 'decrypt',
    })
    const header = decodeEnvelope(unb64u(env)!)!
    const moved = b64u(encodeEnvelope({ ...header, ...over }))
    expect(await open({ root, env: moved, f: { ...f, ...over }, frank, signer })).toEqual({
      ok: false,
      reason: 'decrypt',
    })
  }
})

test('content whose own timer differs from its place is not sealed', async () => {
  const inner = message()
  expect(await seal({ root, f: place({ timer: 300 }), inner, sign, pad: 'standard' })).toBeNull()
  const bad = message({ fk: 'short' })
  expect(await seal({ root, f: place(), inner: bad, sign, pad: 'standard' })).toBeNull()
})

test('a signature of another device, a wrong commitment and a wrong sender each fail', async () => {
  const f = place()
  const { env, frank } = await sealed(f, message())
  const other = hybrid.getPublicKey(new Uint8Array(32).fill(0x44))
  expect(await open({ root, env, f, frank, signer: { ...signer, pub: other } })).toEqual({
    ok: false,
    reason: 'signature',
  })
  expect(await open({ root, env, f, frank: '00'.repeat(32), signer })).toEqual({
    ok: false,
    reason: 'frank',
  })
  const named = message({ from: { u: 'alice', d: '0b'.repeat(16) } })
  const forged = await sealed(f, named)
  const opened = await open({ root, env: forged.env, f, frank: forged.frank, signer })
  expect(opened).toMatchObject({ ok: false, reason: 'sender', inner: named })
  const account = await sealed(f, message({ from: { u: 'mallory', d: '0a'.repeat(16) } }))
  expect(await open({ root, env: account.env, f, frank: account.frank, signer })).toMatchObject({
    ok: false,
    reason: 'sender',
  })
})

const row = (over: Partial<Parameters<typeof marks>[0]> = {}) => ({
  id: 100,
  group: GROUP,
  epoch: 7,
  created_at: 1_700_000_000,
  mentions: [] as string[],
  reply_to: null as number | null,
  ...over,
})

const nothing = (): Seen => ({ highestIdAtEnd: new Map(), epochEnds: new Map() })

test('of two rows with one inner id only the lower server id is shown', () => {
  const first = new Map([['ab'.repeat(16), 100]])
  expect(marks(row({ id: 100 }), message(), nothing(), first)).toEqual([])
  expect(marks(row({ id: 101 }), message(), nothing(), first)).toEqual(['replay'])
})

test('an envelope of a closed epoch is late by id or by time', () => {
  const key = `${GROUP}:7`
  const seen: Seen = { highestIdAtEnd: new Map([[key, 100]]), epochEnds: new Map() }
  expect(marks(row({ id: 100 }), message(), seen, new Map())).toEqual([])
  expect(marks(row({ id: 101 }), message(), seen, new Map())).toEqual(['late'])
  expect(marks(row({ id: 101, epoch: 8 }), message(), seen, new Map())).toEqual([])
  const ended: Seen = { highestIdAtEnd: new Map(), epochEnds: new Map([[key, 1_700_000_000]]) }
  const at = (secs: number) =>
    marks(row({ created_at: secs }), message({ ts: secs * 1000 }), ended, new Map())
  expect(at(1_700_000_300)).toEqual([])
  expect(at(1_700_000_301)).toEqual(['late'])
})

test('a sent time more than five minutes from the server time is marked', () => {
  const at = (ts: number) => marks(row(), message({ ts }), nothing(), new Map())
  expect(at(1_700_000_300_000)).toEqual([])
  expect(at(1_700_000_300_001)).toEqual(['time'])
  expect(at(1_699_999_699_999)).toEqual(['time'])
})

test('a clear ping the content does not explain is marked', () => {
  const said = message({ mentions: ['bob'], reply_to: 55 })
  expect(marks(row({ mentions: ['bob'], reply_to: 55 }), said, nothing(), new Map())).toEqual([])
  expect(marks(row({ mentions: ['bob', 'carol'] }), said, nothing(), new Map())).toEqual([
    'unexplained_ping',
  ])
  expect(marks(row({ reply_to: 56 }), said, nothing(), new Map())).toEqual(['unexplained_ping'])
  expect(marks(row(), said, nothing(), new Map())).toEqual([])
})

test('a forward that does not fit is known before it is sealed', async () => {
  const original = { inner: 'x'.repeat(40_000), aad: '', sig: '', signature_pub: '' }
  const small = message({ fwd: { author: 'bob', created_at: 1, origin: 'c:1', original } })
  expect(encodedFits(small, 'standard')).toBe(true)
  const large = message({
    text: 'y'.repeat(30_000),
    fwd: { author: 'bob', created_at: 1, origin: 'c:1', original },
  })
  expect(encodedFits(large, 'standard')).toBe(false)
  expect(encodedFits(large, 'off')).toBe(false)
  expect(await seal({ root, f: place(), inner: large, sign, pad: 'standard' })).toBeNull()
  const without = message({
    text: 'y'.repeat(30_000),
    fwd: { author: 'bob', created_at: 1, origin: 'c:1' },
  })
  expect(encodedFits(without, 'standard')).toBe(true)
})

test('the longest message with a file fits the largest bucket', () => {
  const file = {
    media_id: '00'.repeat(16),
    key: 'A'.repeat(43),
    prefix: 'A'.repeat(11),
    chunk: 65_536,
    size: Number.MAX_SAFE_INTEGER,
    sha256: '00'.repeat(32),
    name: 'n'.repeat(255),
    mime: 'm'.repeat(127),
    thumb: 'A'.repeat(Math.ceil((8 * 1024) / 3) * 4),
  }
  const of = (points: number) => message({ text: '\u{1F600}'.repeat(points), file, exp: 2_592_000 })
  expect(encodedFits(of(12_288), 'standard')).toBe(true)
  expect(encodedFits(of(12_288), 'large')).toBe(true)
  expect(encodedFits(of(16_384), 'standard')).toBe(false)
})

test('control characters are dropped and half a surrogate pair is replaced', () => {
  expect(cleanText('a\u0000b\u0007c\td\ne\u001ff\rg')).toBe('abc\td\nefg')
  expect(cleanText('x\ud83dy')).toBe('x\ufffdy')
  expect(cleanText('x\ude00y')).toBe('x\ufffdy')
  expect(cleanText('x\u{1F600}y')).toBe('x\u{1F600}y')
})

test('envelope bytes that mean nothing are refused', async () => {
  const { env } = await sealed(place({ timer: 3_600, window: 5 }), message({ exp: 3_600 }))
  const bytes = unb64u(env)!
  const header = decodeEnvelope(bytes)!
  expect(b64u(encodeEnvelope(header))).toBe(env)
  expect(decodeEnvelope(bytes.subarray(0, bytes.length - 1))).toBeNull()
  expect(decodeEnvelope(new Uint8Array([...bytes, 0]))).toBeNull()
  expect(decodeEnvelope(new Uint8Array([2, ...bytes.subarray(1)]))).toBeNull()
  expect(decodeEnvelope(encodeEnvelope({ ...header, timer: 0 }))).toBeNull()
  expect(decodeEnvelope(encodeEnvelope({ ...header, ciphertext: new Uint8Array(15) }))).toBeNull()
})

test('every seal draws its own nonce, and a source that gives the wrong length seals nothing', async () => {
  const f = place()
  const inner = message()
  const nonces = new Set<string>()
  for (let i = 0; i < 4; i++)
    nonces.add(b64u(decodeEnvelope(unb64u((await sealed(f, inner)).env)!)!.nonce))
  expect(nonces.size).toBe(4)
  const short = await seal({
    root,
    f,
    inner,
    sign,
    pad: 'standard',
    random: n => new Uint8Array(n - 1),
  })
  expect(short).toBeNull()
  type Options = Parameters<typeof seal>[0]
  // @ts-expect-error A caller can't pick the nonce.
  const picked: Options = { root, f, inner, sign, pad: 'standard', nonce: root }
  expect(picked.root).toBe(root)
})
