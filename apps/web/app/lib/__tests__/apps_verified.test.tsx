import { expect, test } from 'bun:test'
import { deflateSync } from 'node:zlib'
import { writePluginPackage } from '@rchat/plugin/package_writer'
import { renderToStaticMarkup as html } from 'react-dom/server'
import { readAppDefinition } from '../apps/builder'
import {
  approvedPublisher,
  readTemplate,
  reviewTemplate,
  templateFile,
  templateShare,
} from '../apps/portable'
import { appTemplates } from '../apps/templates'
import type { PublisherQuestion, TemplateAdmission } from '../apps/verified'
import { sha256 } from '../crypto/hash'
import { signer } from '../crypto/sig'
import { SUITE, type SuiteId } from '../crypto/suite'
import { b64u, concat, utf8 } from '../p2p/canonical'
import { canonicalData } from '../packages/value'
import { digestHex } from '../packages/signature'

const board = appTemplates[0]
const share = (data: Uint8Array) => 'rchat-app:1:' + b64u(deflateSync(data))

type Options = {
  seed?: number
  suite?: SuiteId
  metadata?: Record<string, unknown>
  definition?: Record<string, unknown>
  rawManifest?: (bytes: Uint8Array) => Uint8Array
  message?: (bytes: Uint8Array) => Uint8Array
}

function signed(options: Options = {}) {
  const author = signer(options.suite ?? SUITE.h1, new Uint8Array(32).fill(options.seed ?? 3))
  try {
    const publicKey = author.publicKey()
    const key = b64u(publicKey)
    const body = utf8(
      JSON.stringify({ ...board, author: { name: board.author.name, key }, ...options.definition })
    )
    const meta = canonicalData({
      format: 1,
      kind: 'template',
      app: board.id,
      version: board.version,
      created: 0,
      needs: [],
      files: { 'app.json': digestHex(body) },
      ...options.metadata,
    })
    const manifest = options.rawManifest?.(meta) ?? meta
    const signature = author.sign(options.message?.(manifest) ?? manifest)
    return { body, manifest, signature, key, fingerprint: digestHex(publicKey) }
  } finally {
    author.free()
  }
}

function zip(
  {
    body,
    manifest,
    signature,
  }: Pick<ReturnType<typeof signed>, 'body' | 'manifest'> & { signature?: Uint8Array },
  extra: string[] = []
) {
  return writePluginPackage([
    ...(signature ? [{ name: 'SIGNATURE', body: signature }] : []),
    { name: 'app.json', body },
    { name: 'manifest.json', body: manifest },
    ...extra.map(name => ({ name, body: utf8('extra') })),
  ])
}

const approve = (q: PublisherQuestion) => q.accept([q.fingerprint, q.manifestHash])
function host(answer: (q: PublisherQuestion) => void = approve) {
  const session = new AbortController()
  const stop = new AbortController()
  const questions: PublisherQuestion[] = []
  const policy: TemplateAdmission = {
    session: session.signal,
    signal: stop.signal,
    place: 'club',
    current: () => true,
    present(q) {
      questions.push(q)
      answer(q)
    },
  }
  return { policy, session, stop, questions }
}

test('the signed source has its own approval and badge, never inherited by drafts or exports', async () => {
  const pkg = signed()
  const data = zip(pkg)
  const { questions, policy } = host()
  await expect(readTemplate(new Blob([data]))).rejects.toThrow('publisher')
  const selection = await reviewTemplate(new Blob([data]), policy)
  if (!selection) throw new Error('Expected a package to review')
  expect(questions).toHaveLength(1)
  const q = questions[0]
  expect(q).toMatchObject({
    app: board.id,
    name: board.name,
    author: board.author.name,
    version: board.version,
    fingerprint: pkg.fingerprint,
    manifestHash: digestHex(pkg.manifest),
  })
  expect(approve(q)).toBe(false)
  expect(Object.isFrozen(selection)).toBe(true)
  expect(approvedPublisher(selection)).toBe(pkg.fingerprint)
  expect(approvedPublisher({ ...selection })).toBeNull()
  const draft = selection.draft()
  expect(draft).toEqual(board)
  expect(approvedPublisher(selection)).toBeNull()
  expect(() => selection.draft()).toThrow()
  draft.name = 'Edited board'
  const exported = await templateFile(draft)
  expect(await exported.arrayBuffer()).toEqual(await (await templateFile(draft)).arrayBuffer())
  expect(await readTemplate(exported)).toEqual(draft)
  expect(await readTemplate(await templateShare(draft))).toEqual(draft)
  expect(await exported.text()).not.toContain(pkg.key)
  expect(() => readAppDefinition(new TextDecoder().decode(pkg.body))).toThrow()
})

test('approval is bound to this manifest, fingerprint and pending question', async () => {
  const pkg = signed()
  const attempts: boolean[] = []
  const { policy } = host(q => {
    attempts.push(
      q.accept([]),
      q.accept([q.fingerprint]),
      q.accept([q.manifestHash]),
      q.accept([q.fingerprint, digestHex(pkg.signature)])
    )
    q.cancel()
    attempts.push(approve(q))
  })
  expect(await reviewTemplate(share(zip(pkg)), policy)).toBeNull()
  expect(attempts).toEqual([false, false, false, false, false])
})

test('ZIP and share imports apply the same approval and downgrade checks in a session and place', async () => {
  const a = signed(),
    b = signed({ seed: 9 })
  const { policy, questions } = host()
  const unsigned = await templateFile(board)
  const plain = await templateShare(board)
  const old = await reviewTemplate(plain, policy)
  if (!old) throw new Error('Expected an unsigned selection')
  expect(approvedPublisher(old)).toBeNull()
  expect(await readTemplate(share(zip(a)), policy)).toEqual(board)
  expect(() => old.draft()).toThrow('publisher key')
  for (const input of [
    plain,
    unsigned,
    share(new Uint8Array(await unsigned.arrayBuffer())),
    new Blob([zip(b)]),
    share(zip(b)),
  ])
    await expect(readTemplate(input, policy)).rejects.toThrow('publisher key')
  expect(questions).toHaveLength(1)
  expect(await readTemplate(new Blob([zip(a)]), policy)).toEqual(board)
  expect(questions).toHaveLength(2)
  expect(await readTemplate(plain, { ...policy, place: 'other' })).toEqual(board)
  expect(await readTemplate(plain, { ...policy, place: 42 })).toEqual(board)
  expect(await readTemplate(plain, host().policy)).toEqual(board)
})

test('blocked keys, existing pins and session changes are checked again before draft release', async () => {
  const pkg = signed(),
    input = new Blob([zip(pkg)])
  const { policy, questions } = host()
  await expect(reviewTemplate(input, { ...policy, pinned: () => 'different' })).rejects.toThrow()
  await expect(reviewTemplate(input, { ...policy, blocked: () => true })).rejects.toThrow()
  await expect(
    reviewTemplate(await templateShare(board), { ...policy, pinned: () => pkg.key })
  ).rejects.toThrow()
  expect(questions).toHaveLength(0)
  let pin: string | null = null
  const changed = host(q => {
    pin = 'other'
    approve(q)
  })
  await expect(reviewTemplate(input, { ...changed.policy, pinned: () => pin })).rejects.toThrow()
  const revoked = host()
  const selected = await reviewTemplate(input, revoked.policy)
  if (!selected) throw new Error('Missing review')
  revoked.session.abort()
  expect(approvedPublisher(selected)).toBeNull()
  expect(() => selected.draft()).toThrow()
  for (const close of ['session', 'stop'] as const) {
    const pending = host(q => {
      pending[close].abort()
      approve(q)
    })
    expect(await reviewTemplate(input, pending.policy)).toBeNull()
    expect(approve(pending.questions[0])).toBe(false)
  }
  const late = host()
  late.policy.current = () => false
  await expect(reviewTemplate(input, late.policy)).rejects.toThrow('Reopen')
  expect(late.questions).toHaveLength(0)
})

test('mixed or incomplete packages and different signature domains never prompt', async () => {
  const valid = signed(),
    other = signed({ seed: 4 })
  const body = utf8(JSON.stringify(board))
  const bad = [
    zip({ ...valid, body: other.body }),
    zip({ ...valid, signature: other.signature }),
    zip({ ...valid, manifest: signed({ metadata: { created: 1 } }).manifest }),
    zip(signed({ definition: { author: { name: board.author.name, key: valid.key + '=' } } })),
    zip(signed({ definition: { author: { name: board.author.name, key: null } } })),
    zip({ ...valid, signature: valid.signature.slice(1) }),
    zip({ ...valid, signature: new Uint8Array() }),
    zip({ ...valid, signature: undefined }),
    zip({
      ...valid,
      signature: canonicalData({ alg: 'ed25519', key: valid.key, sig: b64u(valid.signature) }),
    }),
    zip(signed({ definition: { author: board.author } })),
    zip(signed({ definition: { author: { name: board.author.name, key: other.key } } })),
    zip(signed({ suite: SUITE.c1 })),
    zip(signed({ message: m => concat(utf8('rchat-plugin-sig-v1\n'), sha256(m)) })),
    zip(signed({ message: m => concat(utf8('rchat-repo-sig-v1\n'), sha256(m)) })),
    zip(signed({ rawManifest: m => concat(utf8(' '), m) })),
    zip(signed({ rawManifest: m => concat(utf8('{"format":1,'), m.slice(1)) })),
    zip(signed({ metadata: { kind: 'data' } })),
    zip(signed({ metadata: { kind: 'full' } })),
    zip(signed({ metadata: { version: '9.9.9' } })),
    zip(signed({ metadata: { app: 'other' } })),
    zip(signed({ metadata: { files: { 'app.json': digestHex(body) } } })),
    zip(signed({ metadata: { needs: ['app_frame'] } })),
    zip(
      signed({
        definition: {
          author: { name: 'Examples', key: valid.key, url: 'https://example.invalid' },
        },
      })
    ),
    zip(
      signed({
        definition: {
          pages: [
            { route: '/', title: 'Example', view: { c: 'image', src: 'https://example.invalid' } },
          ],
        },
      })
    ),
    zip(valid, ['assets/icon.png']),
    zip(valid, ['SIGNATURE']),
    zip(valid, ['data/cards.jsonl']),
  ]
  const { policy, questions } = host()
  for (const bytes of bad) {
    await expect(reviewTemplate(new Blob([bytes]), policy)).rejects.toThrow()
    await expect(reviewTemplate(share(bytes), policy)).rejects.toThrow()
  }
  await expect(reviewTemplate(share(valid.body), policy)).rejects.toThrow()
  await expect(reviewTemplate(new Blob([zip(valid)]), policy, board)).rejects.toThrow('newer')
  expect(questions).toHaveLength(0)
})

test('publisher controls require consent and show the verified key only on the approved source', async () => {
  const { PublisherApproval, TemplateSummary } = await import('../../components/apps/verified')
  const pkg = signed()
  const { policy } = host()
  const old = await reviewTemplate(await templateFile(board), policy)
  if (!old) throw new Error('Expected unsigned template')
  expect(html(<TemplateSummary selected={old} load={() => {}} />)).toContain('(unverified)')
  let prompt = ''
  policy.present = q => {
    prompt = html(<PublisherApproval question={q} />)
    approve(q)
  }
  const selection = await reviewTemplate(new Blob([zip(pkg)]), policy)
  if (!selection) throw new Error('Expected a package to review')
  expect(prompt).toContain('Check the publisher key')
  expect(prompt).toContain(board.author.name)
  expect(prompt).toContain(pkg.fingerprint)
  expect(prompt).toContain('Cancel import')
  expect(prompt).toContain('disabled=""')
  expect(prompt).not.toContain('Verified publisher key')
  const summary = html(<TemplateSummary selected={selection} load={() => {}} />)
  expect(summary).toContain('Verified publisher key for this package')
  expect(summary).toContain('Load unsigned copy into editor')
  expect(summary).toContain(pkg.fingerprint)
  expect(summary).not.toContain(pkg.key)
})

test('concurrent approvals cannot replace the first publisher and a late block invalidates a badge', async () => {
  const waiting = Promise.withResolvers<PublisherQuestion>()
  const { policy } = host(q => waiting.resolve(q))
  const older = reviewTemplate(new Blob([zip(signed({ seed: 9 }))]), policy)
  const oldPrompt = await waiting.promise
  let blocked = false
  const current = await reviewTemplate(share(zip(signed())), {
    ...policy,
    present: approve,
    blocked: () => blocked,
  })
  if (!current) throw new Error('Missing package selection')
  expect(approve(oldPrompt)).toBe(true)
  await expect(older).rejects.toThrow('publisher key')
  blocked = true
  expect(approvedPublisher(current)).toBeNull()
  expect(() => current.draft()).toThrow('publisher key')
})

test('changing the workspace or account during review cannot carry approval to another place', async () => {
  const input = new Blob([zip(signed())])
  const { policy } = host()
  const moved = {
    ...policy,
    present(q: PublisherQuestion) {
      moved.place = 'another'
      approve(q)
    },
  }
  expect(await reviewTemplate(input, moved)).toBeNull()
  const switched = {
    ...policy,
    present(q: PublisherQuestion) {
      switched.session = new AbortController().signal
      approve(q)
    },
  }
  expect(await reviewTemplate(input, switched)).toBeNull()
  expect(await readTemplate(await templateShare(board), policy)).toEqual(board)
})
