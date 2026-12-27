import { expect, test } from 'bun:test'
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { renderToStaticMarkup } from 'react-dom/server'
import { CarrierReceipts } from '../../components/letters/mixed_receipts'
import { ForwardedMessages } from '../../components/letters/forward'
import { blind } from '../p2p/letters/objects'
import type { PeerLetters } from '../p2p/letters/adapter'
import { fromStore } from '../load'
import { ManualTime } from './helpers/test_clock'
import { LetterComposer, LetterView } from '../../components/letters'
import { AccountProvider } from '../client/react'
import { testAccount } from './test_account'
import { own } from './helpers/fixture'
import { LetterMailbox } from '../letters/mailbox'
import { submitAccount } from '../letters/mixed'
import type { MixedBridge, Submission } from '../letters/mixed_auth'
import { objectId, parentProof } from '../letters/seal_crypto'
import {
  LetterObjectSchema,
  LetterCoreSchema,
  SealBodySchema,
  SealSchema,
} from '../fed/gen/rchat/fed/v1/letters_pb'
import { b64u, concat, fromB64u, utf8 } from '../p2p/canonical'
import { sha256 } from '../crypto/hash'
import { signer } from '../crypto/sig'
import { SUITE } from '../crypto/suite'
import { hashBlob } from '../p2p/hashing'
import { ready as coreReady } from '../p2p/core_load'

const home = 'https://home.example'
const author = 'bob@home.example'
const draft = { to: ['alice'], cc: [], bcc: ['carol'], subject: 'Plans', body: 'Reply only' }

test('a legacy account reply can attach a file, with no P2P recipient or prior text in the compose surface', () => {
  const account = testAccount('bob', home)
  const box = new LetterMailbox()
  const { cid } = box.send('alice@home.example', {
    ...draft,
    to: [author],
    bcc: [],
    body: 'Original message',
  })
  const view = box.view(author, cid)!
  const node = view.nodes[0]
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <LetterComposer
        account="bob"
        home={home}
        draftId={node.id}
        initial={{ ...draft, parent: node.id, cid }}
        parent={node}
        storage={{ getItem: () => null, setItem: () => {}, removeItem: () => {} }}
        onSend={async () => {}}
      />
    </AccountProvider>
  )
  expect(html).toContain('Attach files')
  expect(html).not.toContain('Original message')
  expect(html).not.toContain('Add a P2P contact')
  const render = (request: boolean, removed: boolean) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <LetterView
          conversation={{ ...view, nodes: [{ ...node, request, removed, mixedGap: 'unchecked' }] }}
        />
      </AccountProvider>
    )
  expect(render(false, false)).toContain('couldn’t be checked')
  expect(render(true, false)).not.toContain('couldn’t be checked')
  expect(render(false, true)).not.toContain('couldn’t be checked')
})

test('legacy account attachment submission preserves the old cid, parent, To and private Bcc without manufacturing a blind or uploading history', async () => {
  await coreReady()
  const key = signer(SUITE.h1, new Uint8Array(32).fill(15))
  own(key, k => k.free())
  const pub = b64u(key.publicKey())
  const kid = b64u(sha256(utf8(JSON.stringify({ kty: 'RC-H1', pub }))))
  const parentBytes = utf8('{"body":"earlier content","files":["private-token"]}')
  const cid = objectId(utf8('root'))
  const parent = objectId(parentBytes)
  const file = new File(['hello'], 'notes.txt', { type: 'text/plain' })
  const hash = await hashBlob(file)
  const meta = {
    name: file.name,
    mime: file.type,
    h: hash.h,
    blocks: hash.blocks.length,
    size: file.size,
  }
  const submitted: Submission[] = []
  const bridge: MixedBridge = {
    author,
    keys: async () => ({ issuer: home, keys: [{ kid, public: pub }] }),
    submit: async req => {
      submitted.push(req)
      const object = fromBinary(LetterObjectSchema, fromB64u(req.object))
      const core = fromBinary(LetterCoreSchema, object.core)
      expect(core.cid).toBe(cid)
      expect(core.parent).toBe(parent)
      expect(core.salt).toHaveLength(0)
      expect(core.share).toHaveLength(0)
      expect(core.files[0].sha256).toEqual(fromB64u(meta.h))
      expect(core.to.map(a => a.who.value)).toEqual(['alice@home.example'])
      const visible = new TextDecoder().decode(object.core)
      for (const value of ['private-token', 'earlier content', 'carol', 'upload-handle'])
        expect(visible).not.toContain(value)
      core.uid = 'registration'
      core.share = [cid, parent]
      core.parentProof = parentProof(parentBytes, author, core.uid)
      object.core = toBinary(LetterCoreSchema, core)
      object.id = objectId(object.core)
      const body = toBinary(
        SealBodySchema,
        create(SealBodySchema, { typ: 'msg', iss: home, sub: author, uid: core.uid, id: object.id })
      )
      const sig = key.sign(concat(utf8('rchat-letter-seal2\0'), body))
      object.seal = toBinary(SealSchema, create(SealSchema, { body, sig, kid }))
      return {
        created: { cid, id: object.id, local: [], remote: [] },
        path: [b64u(toBinary(LetterObjectSchema, object))],
      }
    },
  }
  const send = { ...draft, cid, parent }
  const result = await submitAccount(
    bridge,
    send,
    undefined,
    1700000000,
    undefined,
    [meta],
    async () => ['upload-handle']
  )
  expect(result.cid).toBe(cid)
  expect(submitted[0]).toMatchObject({
    path: [],
    files: ['upload-handle'],
    bcc: ['carol@home.example'],
  })
  expect(submitted[0].carrier).toBeUndefined()
  await expect(
    submitAccount(bridge, { ...send, to: ['p2p:peer'] }, undefined, 1700000000, undefined, [meta])
  ).rejects.toThrow()
  await expect(
    submitAccount(bridge, { ...send, sealed: true }, undefined, 1700000000, undefined, [meta])
  ).rejects.toThrow()
  expect(submitted).toHaveLength(1)
})

test('hosted snapshots hide unknown peer keys and local Bcc receipts require the matching author and envelope', () => {
  const account = testAccount('bob', home)
  const key = b64u(new Uint8Array(32).fill(19))
  const peer = 'p2p:' + key
  const salt = new Uint8Array(16).fill(14)
  const box = new LetterMailbox()
  const { cid } = box.send(author, draft)
  const node = {
    ...box.view(author, cid)!.nodes[0],
    mixedSalt: b64u(salt),
    bcc: ['p2p~' + blind(salt, key)],
  }
  const rows: Awaited<ReturnType<PeerLetters['carried']>> = [
    { id: node.id, author, peer, via: 'bcc', status: 'sent' },
  ]
  const store = { getState: () => rows, subscribe: () => () => {} }
  const receipts = fromStore<typeof rows, typeof rows>(
    new ManualTime(),
    store,
    (v, make) => make.ready(v),
    null
  ).get()
  const render = (n: typeof node) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <CarrierReceipts node={n} carriers={[]} receipts={receipts} />
        <ForwardedMessages
          quotes={[{ source: 'receipt', subject: '', body: 'Selected text', ts: 12, author: peer }]}
          forwarder={peer}
        />
      </AccountProvider>
    )
  const visible = render(node)
  expect(visible).toContain('Bcc · Sent to')
  expect(visible).toContain('P2P identity')
  expect(visible).not.toContain(key)
  for (const hidden of [
    { request: true },
    { removed: true },
    { via: 'to' as const },
    { author: 'bob@other.example' },
    { bcc: [] },
    { mixedSalt: b64u(new Uint8Array(16)) },
  ]) {
    expect(render({ ...node, ...hidden })).not.toContain('Bcc · Sent to')
  }
})
