import { expect, test } from 'bun:test'
import { hybrid } from './fixtures/hybrid_keys'
import { open, seal } from './helpers/envelope'
import { SIG_LEN } from '../e2ee/profile'
import { b64u, unb64u } from '../e2ee/bytes'
import { messageInner } from '../e2ee/content'
import { encodedFits, type AadFields, type Inner } from '../e2ee/envelope'
import { checkForward, forwardOf, revealOf, type Proof } from '../e2ee/forward'

const seed = new Uint8Array(32).fill(0x33)
const pub = hybrid.getPublicKey(seed)
const DEVICE = '0a'.repeat(16)
const root = new Uint8Array(32).fill(1)
const f: AadFields = {
  group: '61'.repeat(16),
  epoch: 7,
  leaf: 3,
  timer: 0,
  window: 0,
  row: 1,
  scope: 'd:42',
  threadRoot: 0,
  target: 0,
}

// A message alice's device sealed, opened again: what a forward or a reveal starts from.
const proofOf = async (inner: Inner): Promise<{ proof: Proof; frank: string }> => {
  const out = await seal({
    root,
    f,
    inner,
    seed: seed,
    pad: 'standard',
  })
  if (!out) throw new Error('did not fit')
  const o = await open({
    root,
    env: out.env,
    f,
    frank: out.frank,
    signer: { pub, username: 'alice', device: DEVICE },
  })
  if (!o.ok) throw new Error('did not open')
  return { proof: { ...o, signaturePub: pub }, frank: out.frank }
}

const original = (text: string) =>
  messageInner({ username: 'alice', device: DEVICE, now: 1_700_000_000_000, text, replyTo: null })

const listed = async (u: string, d: string) => (u === 'alice' && d === DEVICE ? pub : null)

test('a forward with its signed original reads as from its author', async () => {
  const { proof } = await proofOf(original('meet at noon'))
  const fwd = forwardOf(proof, 1_700_000_000, 'dm', () => true)
  expect(fwd.author).toBe('alice')
  expect(fwd.original?.signature_pub).toBe(b64u(pub))
  expect(await checkForward(fwd, 'meet at noon', listed)).toEqual({
    author: 'alice',
    created_at: 1_700_000_000,
    text: 'meet at noon',
  })
})

test('a changed text, another key or a device the directory lacks reads as unverified', async () => {
  const { proof } = await proofOf(original('meet at noon'))
  const fwd = forwardOf(proof, 1_700_000_000, 'dm', () => true)
  const unverified = { author: null, created_at: null, text: null }
  expect(await checkForward(fwd, 'meet at five', listed)).toEqual(unverified)
  expect(await checkForward(fwd, 'meet at noon', async () => null)).toEqual(unverified)
  const other = hybrid.getPublicKey(new Uint8Array(32).fill(9))
  expect(await checkForward(fwd, 'meet at noon', async () => other)).toEqual(unverified)
  const sig = unb64u(fwd.original!.sig)!
  sig[0] ^= 1
  const forged = { ...fwd, original: { ...fwd.original!, sig: b64u(sig) } }
  expect(await checkForward(forged, 'meet at noon', listed)).toEqual(unverified)
  expect(await checkForward({ ...fwd, author: 'bob' }, 'meet at noon', listed)).toEqual(unverified)
  expect(await checkForward({ nonsense: true }, 'meet at noon', listed)).toEqual(unverified)
})

test('an original that would not fit is left out', async () => {
  const text = '\u{1F600}'.repeat(12_000)
  const { proof } = await proofOf(original(text))
  const fits = (fwd: unknown) =>
    encodedFits(
      messageInner({
        username: 'bob',
        device: '0b'.repeat(16),
        now: 1,
        text,
        replyTo: null,
        fwd: fwd as never,
      }),
      'standard'
    )
  const fwd = forwardOf(proof, 1, 'dm', fits)
  expect(fwd.original).toBeUndefined()
  expect((await checkForward(fwd, text, listed)).author).toBeNull()
  const small = await proofOf(original('short'))
  expect(forwardOf(small.proof, 1, 'dm', fits).original).not.toBeUndefined()
})

test('a forward of a forward keeps the first source', async () => {
  const { proof } = await proofOf(original('first'))
  const first = forwardOf(proof, 5, 'dm', () => true)
  const again = await proofOf({ ...original('first'), fwd: first })
  expect(forwardOf(again.proof, 9, 'dm', () => true)).toEqual(first)
})

test('the reveal is the signed plaintext the server splits and checks', async () => {
  const { proof, frank } = await proofOf(original('reveal me'))
  const bytes = unb64u(revealOf(proof))!
  const len = new DataView(bytes.buffer).getUint32(0)
  expect(len).toBe(proof.raw.length)
  const raw = bytes.subarray(4, 4 + len)
  const sig = bytes.subarray(4 + len)
  expect(sig.length).toBe(SIG_LEN)
  const fk = unb64u(String(proof.inner.fk))!
  expect(fk.length).toBe(32)
  expect(raw).toEqual(proof.raw)
  expect(frank).toHaveLength(128)
  expect(new TextDecoder().decode(raw)).toContain('reveal me')
})
