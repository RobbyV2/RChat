import { describe, expect, test } from 'bun:test'
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { ops } from '../asks'
import type { AccountSession } from '../client/session'
import { decapsulator, hpkeOpen } from '../crypto/kem'
import { b64u, cat, utf8 } from '../e2ee/bytes'
import {
  bytes,
  makeLetterPublication,
  type LetterDevice,
  type LetterItem,
} from '../e2ee/letter_key'
import { KEY_SUITE, kemPubOf, signaturePubOf, signWith } from '../e2ee/profile'
import {
  LetterCoreSchema,
  SealedContentSchema,
  SnapshotCoreSchema,
  SnapshotSchema,
} from '../fed/gen/rchat/fed/v1/letters_pb'
import { buildSealed, openCopies, type Copy, type SealInput } from '../letters/seal_chain'
import { commitment, objectId, openContent, sealContent, wrapInfo } from '../letters/seal_crypto'
import { encryptedFiles, fileContents } from '../letters/seal_files'
import { sealedMail } from '../letters/sealed_mail'
import { ensureCrypto } from './helpers/crypto'
import { own } from './helpers/fixture'

await ensureCrypto()

const alice = 'alice@a.test'
const bob = 'bob@a.test'
const carol = 'carol@a.test'
const blind = 'blind@a.test'
const secret = (n: number) => new Uint8Array(32).fill(n)
const seeds = new Map([alice, bob, carol, blind].map((a, i) => [a, secret(i + 10)]))
const keys = new Map([...seeds].map(([a, seed]) => [a, kemPubOf(seed)]))
const backup = (address: string): LetterItem => ({
  public: b64u(keys.get(address)!),
  version: 1,
  data: 'encrypted-test-item',
})

// Use real recipient-bound wraps. Only the worker's encrypted item store is a fixture.
function deviceFor(address: string): LetterDevice {
  const seed = seeds.get(address)!
  return {
    newLetterKey: async () => backup(address),
    signLetterKey: async binding => [
      b64u(signaturePubOf(seed)),
      b64u(signWith(seed, cat(utf8('rchat-letter-key2\0'), binding))),
    ],
    openLetter: async (item, recipient, object, wrap) => {
      if (
        item.public !== backup(address).public ||
        item.version !== 1 ||
        item.data !== backup(address).data
      )
        throw new Error('Wrong backup item.')
      if (!object && !wrap.length) return null
      const key = decapsulator(KEY_SUITE, seed)
      try {
        const opened = hpkeOpen(key, wrapInfo(object, recipient), new Uint8Array(), wrap)
        if ('refused' in opened) throw new Error('Wrong recipient or object.')
        return b64u(opened)
      } finally {
        key.free()
      }
    },
  }
}

const make = (fields: Partial<SealInput> = {}) =>
  buildSealed({
    author: alice,
    uid: '1',
    now: 10,
    to: [bob],
    cc: [],
    bcc: [],
    subject: 'Private subject',
    body: 'Only for the holders',
    files: [],
    keys,
    ...fields,
  })

type Sent = ReturnType<typeof make>
function copy(sent: Sent, address: string, reasons: string, request = false): Copy {
  const raw = bytes(sent.core)
  const c = fromBinary(LetterCoreSchema, raw)
  const id = objectId(raw)
  return {
    id,
    cid: c.cid || id,
    parent: c.parent || null,
    author: c.author,
    reasons,
    request,
    sealed: {
      core: sent.core,
      snapshot: sent.snapshot,
      wrap: reasons === 'chain' ? null : sent.recipients.find(r => r.address === address)?.wrap,
    },
  }
}
async function read(sent: Sent, address = bob, reasons = 'to') {
  const m = copy(sent, address, reasons)
  const opened = await openCopies([m], address, [backup(address)], deviceFor(address))
  return opened.get(m.id)!
}

describe('sealed recipient copies', () => {
  test('only the addressed wrap works, including an older key restored after rotation', async () => {
    const sent = make({ cc: [carol], bcc: [blind] })
    const bcc = copy(sent, blind, 'bcc')
    const next = { ...backup(blind), public: b64u(kemPubOf(secret(111))), version: 2 }
    const readBlind = (m: Copy, items = [next, backup(blind)]) =>
      openCopies([m], blind, items, deviceFor(blind))
    expect((await readBlind(bcc)).get(bcc.id)?.content.body).toBe('Only for the holders')
    expect((await readBlind(bcc, [next])).size).toBe(0)
    expect((await readBlind(bcc, [{ ...backup(blind), data: 'damaged' }])).size).toBe(0)
    expect((await readBlind({ ...bcc, sealed: copy(sent, bob, 'to').sealed })).size).toBe(0)
    expect((await readBlind({ ...bcc, reasons: 'cc' })).size).toBe(0)
    expect((await readBlind({ ...bcc, to: [blind] })).size).toBe(0)
    expect((await read(sent, alice, 'author')).content.subject).toBe('Private subject')
    expect((await read(sent, carol, 'cc')).content.subject).toBe('Private subject')
    expect(new TextDecoder().decode(bytes(sent.core))).not.toContain(blind)
    expect(() => make({ bcc: [bob] })).toThrow()
  })

  test('a fork shares only its parent path after acceptance and never unlocks a private sibling', async () => {
    const root = make({ bcc: [blind] })
    const parent = await read(root)
    const privateReply = make({ author: bob, to: [alice], parent, body: 'Private sibling' })
    const added = make({ author: bob, to: [carol], bcc: [blind], parent, body: '🌍'.repeat(2001) })
    const direct = copy(added, carol, 'to')
    const ancestor = copy(root, carol, 'chain')
    const sibling = copy(privateReply, carol, 'chain')
    const open = (copies: Copy[]) => openCopies(copies, carol, [backup(carol)], deviceFor(carol))
    const request = await open([{ ...direct, request: true }, ancestor, sibling])
    const preview = request.get(direct.id)!
    expect([...preview.content.subject, ...preview.content.body]).toHaveLength(2000)
    expect(preview.content.keys).toHaveLength(0)
    expect(request.size).toBe(1)
    expect(() => make({ forward: preview })).toThrow('Accept')
    const accepted = await open([sibling, ancestor, direct])
    expect(accepted.get(ancestor.id)?.content.body).toBe(parent.content.body)
    expect(accepted.has(sibling.id)).toBe(false)
    expect(accepted.get(direct.id)?.content.keys.map(k => k.id)).toEqual([ancestor.id])
    expect((await open([{ ...ancestor, reasons: 'to' }, direct])).has(ancestor.id)).toBe(false)
    const addedBlind = await read(added, blind, 'bcc')
    expect(addedBlind.content.keys.map(k => k.id)).toEqual([ancestor.id])
    const next = make({ author: carol, to: [alice], parent: accepted.get(direct.id) })
    expect((await read(next, alice)).content.keys.map(k => k.id)).toEqual([ancestor.id, direct.id])
    expect(privateReply.recipients.map(r => r.address)).toEqual([bob, alice])
  })

  test('file details stay encrypted and both ciphertext and plaintext integrity checks apply', async () => {
    const [file] = await encryptedFiles(
      [new File(['private data'], 'private-name.txt', { type: 'text/plain' })],
      true
    )
    const sent = make({ files: [file] })
    const msg = await read(sent)
    expect(msg.core.files[0].name).toBe('')
    expect(msg.core.files[0].mime).toBe('')
    expect(msg.core.files[0].size).toBe(65560n)
    expect(msg.content.files[0].name).toBe('private-name.txt')
    expect(new TextDecoder().decode(bytes(sent.core))).not.toContain('private-name.txt')
    expect(await (await fileContents(sent.files[0], file.meta, file.secret)).text()).toBe(
      'private data'
    )
    const damaged = bytes(sent.files[0])
    damaged[8] ^= 1
    await expect(fileContents(b64u(damaged), file.meta, file.secret)).rejects.toThrow()
    await expect(
      fileContents(file.data, file.meta, { ...file.secret, sha256: secret(0) })
    ).rejects.toThrow()
    await expect(
      fileContents(file.data, { ...file.meta, name: 'clear' }, file.secret)
    ).rejects.toThrow()
    const pending = copy(sent, bob, 'to', true)
    const preview = await openCopies([pending], bob, [backup(bob)], deviceFor(bob))
    expect(preview.get(pending.id)?.content.files).toHaveLength(0)
  })

  test('one or two protobuf padding fields cover varint size transitions', () => {
    const key = secret(4)
    for (const n of [124, 125, 126, 49144, 49145, 49146]) {
      const content = create(SealedContentSchema, { body: 'a'.repeat(Math.min(n, 20000)) })
      // Long UTF-8 text can cross the second length boundary within the body cap.
      if (n > 20000) content.body = '🌍'.repeat(Math.floor(n / 4)) + 'a'.repeat(n % 4)
      const size = toBinary(SealedContentSchema, content).length
      const sealed = sealContent(content, key)
      expect(sealed.length).toBe((size < 256 ? 256 : 65536) + 28)
      expect(openContent(key, commitment(key), sealed).body).toBe(content.body)
    }
  })
})

test('sealing a forward re-encrypts the selected files separately from new attachments', async () => {
  const stored = new Map<string, string>()
  const prior = Object.getOwnPropertyDescriptor(globalThis, 'localStorage')
  own(prior, d => {
    if (d) Object.defineProperty(globalThis, 'localStorage', d)
    else Reflect.deleteProperty(globalThis, 'localStorage')
  })
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => stored.set(key, value),
    },
  })
  const source = make({
    bcc: [blind],
    files: await encryptedFiles(
      [new File(['original bytes'], 'original.txt', { type: 'text/plain' })],
      true
    ),
  })
  const original = await read(source)
  const device = deviceFor(bob)
  const active = await makeLetterPublication(device, bob, '2', 10)
  const target = await makeLetterPublication(deviceFor(carol), carol, '3', 10)
  let sent: Sent | undefined
  let downloads = 0
  let available = true
  let sentAt = 11
  let rotated = false
  let items = [active.backup]
  let session = new AbortController()
  let switchSession = false
  const account = {
    lifetime: { sessionMark: () => session.signal },
    conn: { origin: 'https://a.test', scoped: (s: string) => s },
    store: {
      getState: () => ({
        me: { username: 'bob' },
        e2ee: { ownAek: b64u(signaturePubOf(seeds.get(bob)!)), prefs: { verifiedOnly: true } },
        e2eeLetterDevice: () => (available ? device : null),
        e2eePeer: async () => ({ trust: 'verified', aek: b64u(signaturePubOf(seeds.get(carol)!)) }),
      }),
    },
    api: {
      call: async (op: unknown, args: { path: { id: string; ord: number }; body: Sent }) => {
        if (op === ops.letters_own_keys)
          return { address: bob, active: active.key, items, uid: '2', now: sentAt }
        if (op === ops.letters_lookup_key) {
          if (switchSession) session = new AbortController()
          return { key: rotated ? null : target.key }
        }
        if (op === ops.letters_sealed_file) {
          downloads++
          const result = args.path.id === original.id ? source : sent!
          return { data: result.files[args.path.ord] }
        }
        if (op === ops.letters_send_sealed) {
          sent = args.body
          return { id: objectId(bytes(sent.core)) }
        }
        throw new Error('Unexpected API operation.')
      },
    },
  } as unknown as AccountSession
  const mail = sealedMail(account, 'bob')
  const draft = {
    sealed: true,
    subject: 'A forward',
    body: 'New note',
    to: ['carol'],
    cc: [],
    bcc: [],
  }
  await mail.recover()
  items = []
  await expect(mail.recover()).rejects.toThrow('missing from the backup')
  items = [active.backup]
  await expect(mail.prepare({ ...draft, bcc: [carol] }, [])).rejects.toThrow('Bcc')
  const without = await mail.prepare(draft, [], undefined, original)
  await without.send()
  expect(downloads).toBe(0)
  expect((await read(sent!, carol)).forwarded?.files).toHaveLength(0)
  const textSnapshot = sent!.snapshot
  await expect(
    mail.prepare(draft, [], undefined, original, false, { at: 750000, confirmation: 'changed' })
  ).rejects.toThrow('keys changed')
  const later = await mail.prepare(draft, [], undefined, original, false, {
    at: 750000,
    confirmation: without.confirmation,
  })
  await expect(later.send()).rejects.toThrow('encryption review')
  sentAt = 750
  rotated = true
  await expect(later.send()).rejects.toThrow('recipient key changed')
  rotated = false
  await later.send()
  expect(fromBinary(LetterCoreSchema, bytes(sent!.core)).ts).toBe(750n)
  expect(JSON.stringify(sent)).not.toContain('New note')
  sentAt = 11
  const review = await mail.prepare(
    draft,
    [new File(['new bytes'], 'new.txt')],
    undefined,
    original,
    true
  )
  expect(downloads).toBe(1)
  await review.send()
  const result = sent!
  const opened = await read(result, carol)
  expect(opened.core.parent).toBe('')
  expect(opened.content.keys).toHaveLength(0)
  expect(opened.forwarded?.author).toBe(alice)
  expect(opened.forwarded?.body).toBe(original.content.body)
  expect(opened.forwarded?.files[0].name).toBe('original.txt')
  expect(opened.forwarded?.files[0].key).not.toEqual(original.content.files[0].key)
  expect(result.files).toHaveLength(2)
  expect(result.files[1] === source.files[0]).toBe(false)
  expect(await (await mail.file(opened, 0)).text()).toBe('new bytes')
  expect(await (await mail.file(opened, 1)).text()).toBe('original bytes')
  await expect(mail.file(opened, 2)).rejects.toThrow()
  const snapshot = fromBinary(SnapshotSchema, bytes(result.snapshot!))
  const core = fromBinary(SnapshotCoreSchema, snapshot.core)
  expect(core.source).toBe(original.id)
  expect(core.files[0].name).toBe('')
  expect(core.files[0].mime).toBe('')
  expect(core.subject + core.body).toBe('')
  expect(JSON.stringify(result)).not.toContain(blind)
  expect(JSON.stringify([...stored])).not.toContain('original.txt')
  expect([...stored.keys()].every(k => k.startsWith('rchat_letter_pin:'))).toBe(true)
  const request = copy(result, carol, 'to', true)
  const preview = (await openCopies([request], carol, [target.backup], deviceFor(carol))).get(
    request.id
  )!
  expect(preview.forwarded).toBeUndefined()
  await expect(mail.file(preview, 0)).rejects.toThrow()
  expect(await read({ ...result, snapshot: textSnapshot }, carol)).toBeUndefined()
  available = false
  await expect(review.send()).rejects.toThrow()
  await expect(mail.file(opened, 0)).rejects.toThrow()
  available = true
  sentAt = 750
  switchSession = true
  await expect(later.send()).rejects.toThrow('account changed')
  expect(sent).toBe(result)
})
