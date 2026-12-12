import { expect, test } from 'bun:test'
import { deflateSync } from 'node:zlib'
import example from '../../../public/app-examples/field-notes.json'
import {
  sharePreview,
  templateSource,
  type TemplateHost,
  type TemplateQuestion,
} from '../apps/app_template'
import { readPreview } from '../apps/preview_definition'
import { signer } from '../crypto/sig'
import { SUITE } from '../crypto/suite'
import { b64u, utf8 } from '../p2p/canonical'
import { readDocument } from '../packages/value'
import { digestHex } from '../sha256'
import { archive } from './helpers/plugin_package'

function host() {
  const pins = new Map<string, string>()
  const questions: TemplateQuestion[] = []
  const policy: TemplateHost = {
    current: () => true,
    namesAllowed: () => true,
    pinned: id => pins.get(id) ?? null,
    pin: (id, key) => !pins.has(id) && !!pins.set(id, key),
    blocked: () => false,
    present(q) {
      questions.push(q)
      q.accept([])
    },
  }
  return { policy, pins, questions }
}

function signed(seed = 5, suite: 1 | 2 = SUITE.h1) {
  const key = signer(suite, new Uint8Array(32).fill(seed))
  try {
    const doc = { ...example, author: { ...example.author, key: b64u(key.publicKey()) } }
    const bytes = utf8(JSON.stringify(doc))
    const manifest = utf8(
      JSON.stringify({
        format: 1,
        kind: 'template',
        app: doc.id,
        version: doc.version,
        created: 1,
        files: { 'app.json': digestHex(bytes) },
        needs: [],
        from: { place: 'p2p', engine: 'local' },
      })
    )
    const entries: [string, Uint8Array][] = [
      ['SIGNATURE', key.sign(manifest)],
      ['app.json', bytes],
      ['manifest.json', manifest],
    ]
    return entries
  } finally {
    key.free()
  }
}

const open = (input: string | Blob, policy: TemplateHost, stop = new AbortController()) =>
  templateSource(input, policy).read(stop.signal)
const denied = async (pending: Promise<unknown>) => {
  expect(
    await pending.then(
      () => false,
      () => true
    )
  ).toBe(true)
}
const zip = (entries: [string, Uint8Array][]) => new Blob([archive(entries).slice()])
const share = (bytes: Uint8Array) => 'rchat-app:1:' + b64u(deflateSync(bytes))

test('previously unsigned shares are refused once the app has a hybrid author pin', async () => {
  const { policy, pins, questions } = host()
  const text = JSON.stringify(example, null, 2)
  const code = await sharePreview(text)
  expect(await open(code, policy)).toBe(text)
  expect(questions[0].aliases).toEqual(['fieldnote'])
  expect(questions[0].fingerprint).toBeNull()
  expect(pins.size).toBe(0)
  const entries = signed()
  const body = await open(zip(entries), policy)
  expect(readPreview(body!).id).toBe(example.id)
  expect(questions[1].known).toBe(false)
  expect(pins.size).toBe(1)
  expect(await open(share(archive(entries)), policy)).toBe(body)
  expect(questions[2].known).toBe(true)
  await denied(open(code, policy))
  await denied(open(zip(signed(6)), policy))
  await denied(open(zip(signed(5, SUITE.c1)), host().policy))
  await denied(sharePreview(body!))
  expect(questions.length).toBe(3)
})

test('revoking while reviewing prevents pinning and opening even after a late answer', async () => {
  const { policy, pins } = host()
  const stop = new AbortController()
  policy.present = q => {
    stop.abort()
    expect(q.accept([])).toBe(false)
  }
  expect(await open(zip(signed()), policy, stop)).toBeNull()
  expect(pins.size).toBe(0)
  policy.present = q => {
    pins.set(example.id, 'different')
    q.accept([])
  }
  await denied(open(zip(signed()), policy))
  expect(pins.get(example.id)).toBe('different')
})

test('malformed definitions and mismatched files never reach review', async () => {
  const { policy, questions } = host()
  const entries = signed()
  for (const [path, bytes] of entries) {
    bytes[0] ^= 1
    await denied(open(zip(entries), policy))
    bytes[0] ^= 1
    await denied(open(zip(entries.filter(([name]) => name !== path)), policy))
  }
  await denied(open(zip([...entries, ['worker.js', utf8('opaque')]]), policy))
  for (const code of [
    'rchat-app:1:AB',
    'rchat-app:1:' + 'a'.repeat(30_000),
    share(new Uint8Array(200_000)),
    share(archive([entries[1]])),
    share(utf8(JSON.stringify({ ...example, collections: [{}] }))),
    share(utf8(JSON.stringify({ ...example, requires: { capabilities: ['app_frame'] } }))),
  ])
    await denied(open(code, policy))
  expect(questions.length).toBe(0)
})

test('author documents allow prose with colons but reject duplicate and invisible keys', () => {
  const good = { a: [{ b: '":\\":' }, { b: 'another' }] }
  expect(readDocument(JSON.stringify(good), 1024)).toEqual(good)
  for (const raw of [
    '{"a":{"b":1,"\\u0062":2}}',
    '{"x":1,"x":2}',
    '{"a":{"__proto__":1}}',
    '{"x":1e999}',
    '{"x":"\\ud805"}',
    '{"x":' + '['.repeat(81) + ']'.repeat(81) + '}',
  ])
    expect(readDocument(raw, 1024)).toBeNull()
})
