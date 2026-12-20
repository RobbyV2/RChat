import { expect, test } from 'bun:test'
import { hybrid } from './fixtures/hybrid_keys'
import { open, seal } from './helpers/envelope'
import type { Message } from '../api/gen'
import { messageInner, openMessage, proofOf, type ContentDeps } from '../e2ee/content'
import { type AadFields, type Inner } from '../e2ee/envelope'

const root = new Uint8Array(32).fill(7)
const alice = hybrid.keygen()
const mallory = hybrid.keygen()
const GID = 'ab'.repeat(16)
const DEVICE = 'cd'.repeat(16)

const place = (dm: number): AadFields => ({
  group: GID,
  epoch: 3,
  leaf: 1,
  timer: 0,
  window: 0,
  row: 1,
  scope: `d:${dm}`,
  threadRoot: 0,
  target: 0,
})

const sealed = async (inner: Inner, key = alice.secretKey, dm = 5) => {
  const out = await seal({
    root,
    f: place(dm),
    inner,
    seed: key,
    pad: 'standard',
  })
  if (!out) throw new Error('did not seal')
  return out
}

const message = (env: string, frank: string, author = 'alice'): Message =>
  ({
    id: 40,
    dm_id: 5,
    channel_id: null,
    author: { username: author },
    content: '',
    kind: 'user',
    e2ee: {
      group: GID,
      epoch: 3,
      sender_leaf: 1,
      device: DEVICE,
      env,
      frank,
      timer: 0,
      expires_at: null,
      media: null,
    },
  }) as unknown as Message

const deps = (pub = alice.publicKey): ContentDeps => ({
  open: (f, env, frank, signer) => open({ root, env, f, frank, signer }),
  signerOf: async (_u, device) => (device === DEVICE ? pub : null),
})

const inner = (o: Partial<{ text: string; from: string }> = {}) =>
  messageInner({
    username: o.from ?? 'alice',
    device: DEVICE,
    text: o.text ?? 'hello\u0007 there',
    replyTo: 12,
    now: 1_700_000_000_000,
  })

test('a sealed message opens and shows its text', async () => {
  const i = inner()
  expect(i.text).toBe('hello there')
  expect(i.reply_to).toBe(12)
  const { env, frank } = await sealed(i)
  const shown = await openMessage(message(env, frank), deps())
  expect(shown.kind).toBe('ok')
  if (shown.kind === 'ok') {
    expect(shown.text).toBe('hello there')
    expect(shown.mismatch).toBe(false)
  }
})

test('only a verified signer can supply an application name', async () => {
  const { env, frank } = await sealed({ ...inner(), application: 'Claimed' })
  const m = message(env, frank)
  const d = deps()
  expect(await openMessage(m, d)).not.toHaveProperty('application')
  const verified: ContentDeps = {
    ...d,
    open: async (...args) => ({ ...(await d.open(...args)), application: 'Reading list' }),
  }
  expect(await openMessage(m, verified)).toMatchObject({ kind: 'ok', application: 'Reading list' })
  expect(await proofOf(m, verified)).not.toHaveProperty('application')
  const other = await sealed(inner({ from: 'carol' }))
  const mismatch = await openMessage(message(other.env, other.frank), verified)
  expect(mismatch).toMatchObject({ kind: 'ok', mismatch: true })
  expect(mismatch).not.toHaveProperty('application')
})

test('a wrong signer shows that it could not be verified', async () => {
  const { env, frank } = await sealed(inner(), mallory.secretKey)
  expect(await openMessage(message(env, frank), deps())).toEqual({
    kind: 'failed',
    reason: 'verify',
  })
})

test('another account named inside the message is a mismatch', async () => {
  const { env, frank } = await sealed(inner({ from: 'carol' }))
  const shown = await openMessage(message(env, frank), deps())
  expect(shown.kind === 'ok' && shown.mismatch).toBe(true)
})

test('an unknown kind asks for an update', async () => {
  const { env, frank } = await sealed({ ...inner(), k: 'sticker' })
  expect(await openMessage(message(env, frank), deps())).toEqual({
    kind: 'failed',
    reason: 'unknown_kind',
  })
})

test('a message sealed for another DM does not open', async () => {
  const { env, frank } = await sealed(inner(), alice.secretKey, 6)
  expect(await openMessage(message(env, frank), deps())).toEqual({
    kind: 'failed',
    reason: 'decrypt',
  })
})

test('a device the directory does not list cannot be verified', async () => {
  const { env, frank } = await sealed(inner())
  const m = message(env, frank)
  const e = m.e2ee
  if (e) e.device = 'ee'.repeat(16)
  expect(await openMessage(m, deps())).toEqual({ kind: 'failed', reason: 'verify' })
})
