import { expect, test } from 'bun:test'
import { create, fromBinary, toBinary } from '@bufbuild/protobuf'
import { forwardingSite } from './helpers/letter_forward_site'
import { own } from './helpers/fixture'
import { waitUntil } from './helpers/test_clock'
import { Hub, makeNode, ManualClock, waitFor } from './p2p_net'
import { b64u, concat, fromB64u, utf8 } from '../p2p/canonical'
import { signer } from '../crypto/sig'
import { sha256 } from '../crypto/hash'
import { SUITE } from '../crypto/suite'
import {
  LetterCoreSchema,
  LetterObjectSchema,
  SnapshotSchema,
  SealSchema,
  SealBodySchema,
} from '../fed/gen/rchat/fed/v1/letters_pb'
import { checkBadge, type MixedBridge, type Submission } from '../letters/mixed_auth'
import { prepareHosted } from '../letters/mixed_files'
import { testAccount } from './test_account'
import { objectId } from '../letters/seal_crypto'
import { Dms } from '../p2p/dm'
import { hashBlob } from '../p2p/hashing'
import { receiver } from '../p2p/letters/frames'
import { PeerLetters } from '../p2p/letters/adapter'
import { address, blind, incomingObject, readObject } from '../p2p/letters/objects'
import { heldPath } from '../p2p/letters/store'
import { LOCAL } from '../p2p/limits'
import { removeP2pDb } from '../p2p/db'
import { mixedLabel, mixedReply, recognized } from '../letters/mixed_contacts'
import { nameText } from '../names'

const host = 'letters.example'
const issuer = 'https://' + host
const now = 1700000000
const wireJson = (obj: object) => b64u(utf8(JSON.stringify(obj)))

function world() {
  const hub = new Hub()
  const clock = new ManualClock()
  const key = signer(SUITE.h1, new Uint8Array(32).fill(5))
  own(key, async () => key.free())
  const pub = b64u(key.publicKey())
  const kid = b64u(sha256(utf8(JSON.stringify({ kty: 'RC-H1', pub }))))
  const badge = (ik: string, sub: string, exp = now + 600) => {
    const input =
      wireJson({ alg: 'RC-H1', kid, typ: 'JWT' }) +
      '.' +
      wireJson({ iss: issuer, sub, aud: 'rchat-p2p-bind', ik, iat: now - 1, exp })
    return input + '.' + b64u(key.sign(utf8(input)))
  }
  const submitted: Submission[] = []
  async function peer(name: string, db?: string) {
    const p = await makeNode(hub, name, { clock, db })
    const author = name.toLowerCase() + '@' + host
    const mixed: MixedBridge = {
      author,
      keys: async h => {
        expect(h).toBe(host)
        return { issuer, keys: [{ kid, public: pub }] }
      },
      submit: async req => {
        submitted.push(req)
        const object = fromBinary(LetterObjectSchema, fromB64u(req.object))
        const core = fromBinary(LetterCoreSchema, object.core)
        if (!object.seal.length) {
          expect(core.author).toBe(author)
          expect(req.carrier).toBe(p.node.binding!)
          core.uid = 'account-registration'
          object.core = toBinary(LetterCoreSchema, core)
          object.id = objectId(object.core)
          const body = toBinary(
            SealBodySchema,
            create(SealBodySchema, {
              typ: 'msg',
              iss: issuer,
              sub: author,
              uid: core.uid,
              id: object.id,
            })
          )
          const sig = key.sign(concat(utf8('rchat-letter-seal2\0'), body))
          object.seal = toBinary(SealSchema, create(SealSchema, { body, sig, kid }))
        } else {
          expect(core.author).toBe(address(p.node.ik))
          expect(req.carrier).toBeUndefined()
          expect(object.binding).toBe(p.node.binding!)
          const m = readObject(req.object, p.node, req.path.length ? undefined : req.snapshots)
          expect(typeof m).toBe('object')
        }
        return {
          created: { id: object.id, cid: core.cid || object.id, local: [], remote: [] },
          path: [...req.path, b64u(toBinary(LetterObjectSchema, object))],
          snapshots: req.snapshots,
        }
      },
    }
    const dms = new Dms({ ...p, clock })
    const uploaded: File[] = []
    mixed.upload = async file => {
      uploaded.push(file)
      return 'private-upload-token-' + uploaded.length
    }
    const letters = new PeerLetters({
      ...p,
      clock,
      mixed,
      perMinute: LOCAL.sync.pushPerMin,
      files: { dms, enabled: () => true, autoMax: () => 0, keepDetails: () => false },
    })
    const enable = async (token = badge(p.node.ik, author)) =>
      p.node.setBadge({ on: true, ik: p.node.ik, sub: author, at: now, exp: now + 600, token })
    const close = () => {
      letters.stop()
      dms.stop()
      p.node.stop()
      p.store.close()
    }
    own(p, async () => {
      close()
      await removeP2pDb(p.db)
    })
    return {
      ...p,
      letters,
      mixed,
      author,
      enable,
      uploaded,
      dms,
      clock,
      close,
      addr: address(p.node.ik),
    }
  }
  return {
    peer,
    badge,
    submitted,
    hostForward: (bridge: MixedBridge) => forwardingSite(bridge, key, kid, issuer, now),
  }
}

type Peer = Awaited<ReturnType<ReturnType<typeof world>['peer']>>
async function link(a: Peer, b: Peer) {
  for (const p of [a, b]) if (p.node.status !== 'online') await p.node.start()
  await a.node.addContact(await b.node.myCard())
  await waitFor(() => b.node.contact(a.node.ik)?.state === 'incoming', 'request', 2000)
  await b.node.accept(a.node.ik)
  await waitFor(
    () => !!a.node.readySessions(b.node.ik).length && !!b.node.readySessions(a.node.ik).length,
    'sessions',
    2000
  )
}
const arrived = async (p: Peer, cid: string) => {
  await waitUntil(
    async () => (await p.letters.list()).some(t => t.cid === cid),
    'mixed delivery',
    2500
  )
  return p.letters.get(cid)
}

test('account author uses its bound carrier for original copies only, peer reply uses the original signed path', async () => {
  const { peer, submitted } = world()
  // Short names can appear by chance in the encoded envelope. Dots keep
  // these actual contact names distinct from any base64url payload.
  const toName = 'Bob.private.contact'
  const bccName = 'Dana.private.contact'
  const a = await peer('Alice'),
    b = await peer(toName),
    d = await peer(bccName)
  await a.enable()
  await b.enable()
  await link(a, b)
  await link(a, d)
  expect(a.node.contact(b.node.ik)?.name).toBe(toName)
  expect(a.node.contact(d.node.ik)?.name).toBe(bccName)
  const draft = {
    subject: 'Plans',
    body: 'Welcome',
    to: ['chris', b.addr],
    cc: [],
    bcc: [d.addr, 'hidden'],
  }
  const { cid } = await a.letters.carry(draft, undefined, a.node.ik, a.author)
  const bob = await arrived(b, cid)
  const dana = await arrived(d, cid)
  expect(bob.conversation.nodes[0]).toMatchObject({
    author: a.author,
    via: 'to',
    to: ['chris@' + host, b.addr],
    bcc: null,
  })
  expect(dana.conversation.nodes[0]).toMatchObject({ author: a.author, via: 'bcc', bcc: [d.addr] })
  expect(await d.store.db.getAll('letters_outbox')).toEqual([])
  expect(await a.letters.list()).toEqual([])
  expect(await a.store.db.getAll('letters_box')).toEqual([])
  const [root] = await heldPath(b.store.db, b.node.ik, cid)
  const blindBob = 'p2p~' + blind(root.core.salt, b.node.ik)
  expect(recognized(blindBob, b64u(root.core.salt), [])).toBe('blind:' + blindBob.slice(4))
  expect(nameText(mixedLabel(blindBob, a.author, b64u(root.core.salt), [])!)).toBe(
    'a P2P contact of ' + a.author
  )
  const hosted = mixedReply(
    issuer,
    'chris',
    cid,
    {
      ...bob.conversation.nodes[0],
      to: ['chris@' + host, blindBob],
      mixedSalt: b64u(root.core.salt),
    },
    'all',
    []
  )
  expect(hosted.to).toEqual(['alice'])
  expect(hosted.dropped).toHaveLength(1)
  const request = JSON.stringify(submitted[0]) + new TextDecoder().decode(root.bytes)
  for (const secret of [b.node.ik, d.node.ik, bccName, toName])
    expect(request).not.toContain(secret)
  expect(new TextDecoder().decode(root.bytes)).not.toContain('hidden')
  expect(JSON.stringify(bob)).not.toContain('hidden@')
  const reply = b.letters.reply(cid, bob.conversation.nodes[0], 'reply')
  expect(reply.to).toEqual([a.author])
  await b.letters.send({ ...reply, body: 'Returning', bcc: ['hidden@' + host] })
  expect(submitted[1].path).toEqual([root.wire])
  const mine = (await b.letters.get(cid)).conversation.nodes[1]
  expect(mine.bcc).toEqual(['hidden@' + host])
  expect(mine.author).toBe(b.addr)
})

test('peer author submits a single device-signed object, with no peer destinations or Bcc in the public core', async () => {
  const { peer, submitted } = world()
  const a = await peer('Anna'),
    b = await peer('Bo')
  await link(a, b)
  await a.enable()
  const draft = {
    subject: 'Planning',
    body: 'Meet',
    to: ['bob@' + host],
    cc: [b.addr],
    bcc: ['other@' + host],
  }
  const { cid } = await a.letters.send(draft)
  const got = await arrived(b, cid)
  expect(got.conversation.nodes[0]).toMatchObject({
    author: a.addr,
    via: 'cc',
    to: ['bob@' + host],
    cc: [b.addr],
    bcc: null,
  })
  const [m] = await heldPath(b.store.db, b.node.ik, cid)
  expect(m.wire).toBe(submitted[0].object)
  expect(submitted[0].bcc).toEqual(['other@' + host])
  expect(new TextDecoder().decode(m.bytes)).not.toContain('other')
  expect(new TextDecoder().decode(m.bytes)).not.toContain(b.node.ik)
  expect(JSON.stringify(got)).not.toContain('other@')
  const object = fromBinary(LetterObjectSchema, fromB64u(m.wire))
  object.seal[3] ^= 1
  await expect(
    incomingObject(b64u(toBinary(LetterObjectSchema, object)), b.node, b.mixed)
  ).rejects.toThrow()
})

test('missing, expired and wrong account badges refuse the whole mixed send without queuing peers', async () => {
  const { peer, submitted, badge } = world()
  const a = await peer('Al'),
    b = await peer('Bea')
  await link(a, b)
  const draft = { subject: '', body: 'Private', to: [b.addr, 'c@' + host], cc: [], bcc: [] }
  await expect(a.letters.send(draft)).rejects.toThrow('badge')
  await expect(a.letters.carry(draft, undefined, a.node.ik, a.author)).rejects.toThrow('badge')
  for (const token of [
    badge(a.node.ik, b.author),
    badge(b.node.ik, a.author),
    badge(a.node.ik, a.author, now),
  ]) {
    await a.enable(token)
    await expect(checkBadge(a.mixed, token, a.node.ik, now, a.author)).rejects.toThrow()
    await expect(a.letters.send(draft)).rejects.toThrow()
  }
  expect(submitted).toHaveLength(0)
  expect(await a.store.db.getAll('letters_outbox')).toEqual([])
  expect(await b.letters.list()).toEqual([])
})

test('hosted and peer letters sign the filename and type that the upload will store', async () => {
  const { peer } = world()
  const a = await peer('Alice')
  const b = await peer('Bob')
  await a.enable()
  await link(a, b)
  const files = [
    new File(['a'], 'path\\ plans\u202e.txt ', { type: 'Text/Plain; charset=utf-8' }),
    new File(['b'], '🚲'.repeat(80) + '.txt'),
    new File(['c'], '..', { type: 'unknown' }),
  ]
  const expected = [
    { name: 'plans.txt', mime: 'text/plain' },
    { name: '🚲'.repeat(62) + '.txt', mime: 'application/octet-stream' },
    { name: 'file', mime: 'application/octet-stream' },
  ]
  const hosted = await prepareHosted(testAccount('alice', issuer), 'alice', files)
  const { cid } = await a.letters.carry(
    { subject: 'Trip', body: '', to: [b.addr, 'local'], cc: [], bcc: [] },
    undefined,
    a.node.ik,
    a.author,
    files
  )
  const attached = (await arrived(b, cid)).files.get(cid)!
  for (const [i, meta] of expected.entries()) {
    expect(hosted[i].meta).toMatchObject(meta)
    expect(attached[i]).toEqual(hosted[i].meta)
    for (const file of [hosted[i].file, a.uploaded[i]]) {
      expect(file.name).toBe(meta.name)
      expect(file.type.split(';')[0]).toBe(meta.mime)
      expect(await file.text()).toBe(await files[i].text())
    }
  }
})

test('an account file shares one signed block root, never a private upload token, on both routes', async () => {
  const { peer, submitted } = world()
  const a = await peer('Alice'),
    b = await peer('Bob'),
    c = await peer('Cleo')
  await a.enable()
  await link(a, b)
  await link(a, c)
  const draft = { subject: 'Trip', body: '', to: [b.addr, 'local'], cc: [], bcc: [] }
  const file = new File(['meeting point'], 'plans.txt', { type: 'text/plain' })
  const { cid } = await a.letters.carry(draft, undefined, a.node.ik, a.author, [file])
  const view = await arrived(b, cid)
  const [att] = view.files.get(cid)!
  expect(submitted[0].files).toEqual(['private-upload-token-1'])
  expect((await hashBlob(a.uploaded[0])).h).toBe(att.h)
  expect(await a.dms.letterFiles?.entitled(b.node.ik, att.h)).toBe(true)
  expect(await a.dms.letterFiles?.entitled(c.node.ik, att.h)).toBe(false)
  const [root] = await heldPath(b.store.db, b.node.ik, cid)
  expect(new TextDecoder().decode(root.bytes)).not.toContain('private-upload')
  await b.dms.blobs.download(att)
  await waitUntil(async () => !!(await b.dms.blobs.record(att.h))?.done, 'file', 2000)
  expect(await (await b.dms.blobs.file(att.h))?.text()).toBe('meeting point')
  await a.node.setBadge(null)
  expect(await a.dms.letterFiles?.entitled(b.node.ik, att.h)).toBe(false)
  await b.enable()
  const reply = await b.letters.send(
    { subject: '', body: 'thanks', to: [a.author], cc: [], bcc: [] },
    [file]
  )
  expect(submitted[1].files).toEqual(['private-upload-token-1'])
  expect((await b.letters.get(reply.cid)).files.get(reply.id)?.[0].h).toBe(att.h)
})

test('an unrelated contact cannot redirect an account object, reuse its carrier badge or alter its seal', async () => {
  const { peer } = world()
  const a = await peer('Alice'),
    b = await peer('Bob'),
    c = await peer('Cleo')
  await a.enable()
  await link(a, b)
  await link(b, c)
  const { cid } = await a.letters.carry(
    { body: 'Hi', subject: '', to: [b.addr], cc: [], bcc: [] },
    undefined,
    a.node.ik,
    a.author
  )
  await arrived(b, cid)
  const [root] = await heldPath(b.store.db, b.node.ik, cid)
  const receive = receiver(c.node, c.clock, 600, c.mixed)
  const session = c.node.readySessions(b.node.ik)[0]
  const bundle = {
    id: cid,
    to: blind(root.core.salt, c.node.ik),
    via: 'bcc',
    start: 0,
    objects: [root.wire],
    more: false,
  }
  await expect(receive({ t: 'letter_push', bundle }, session)).rejects.toThrow()
  await expect(
    receive({ t: 'letter_push', bundle: { ...bundle, carrier: a.node.binding } }, session)
  ).rejects.toThrow()
  const invalid = fromBinary(LetterObjectSchema, fromB64u(root.wire))
  invalid.seal[invalid.seal.length - 1] ^= 1
  await expect(
    incomingObject(b64u(toBinary(LetterObjectSchema, invalid)), c.node, c.mixed)
  ).rejects.toThrow()
  expect(await c.letters.list()).toEqual([])
})

test('account refusal cannot be silently downgraded to a peer-only send or leave peer delivery jobs', async () => {
  const { peer } = world()
  const a = await peer('Alice'),
    b = await peer('Bob')
  await link(a, b)
  await a.enable()
  a.mixed.submit = async () => {
    throw new Error('Account blocked')
  }
  const draft = { subject: '', body: 'Private', to: [b.addr, 'other@' + host], cc: [], bcc: [] }
  await expect(a.letters.send(draft)).rejects.toThrow('Account blocked')
  await expect(a.letters.carry(draft, undefined, a.node.ik, a.author)).rejects.toThrow(
    'Account blocked'
  )
  expect(await a.store.db.getAll('letters_outbox')).toEqual([])
  expect(await b.letters.list()).toEqual([])
})

test('a signed hosted forward keeps its file, private envelope and authenticated receipts across the carrier and both reply directions', async () => {
  const { peer, hostForward, submitted } = world()
  const a = await peer('Alice'),
    b = await peer('Bob'),
    c = await peer('Cleo'),
    d = await peer('Dana')
  await a.enable()
  await b.enable()
  await link(a, b)
  await link(a, c)
  await link(a, d)
  await link(b, c)
  await c.node.setPaused(true)
  const site = await hostForward(a.mixed)
  const draft = {
    subject: 'Fwd: First plan',
    body: '',
    to: ['user', b.addr],
    cc: [c.addr],
    bcc: [d.addr, 'hidden'],
  }
  const { cid } = await a.letters.carryForward(draft, site.selection, a.node.ik, a.author)
  const bob = await arrived(b, cid)
  const dana = await arrived(d, cid)
  const root = site.roots.get(cid)!
  expect(site.downloads).toEqual([cid])
  expect(site.calls[0].items).toEqual([
    { cid: site.selection.cid, id: site.selection.quotes[0].source },
  ])
  expect(site.calls[0].bcc).toContain('hidden@' + host)
  expect(site.calls[0].to[1]).toMatch(/^p2p~[\w-]{22}$/)
  for (const value of ['Use the side entrance', 'plan.txt', b.node.ik, c.node.ik, d.node.ik])
    expect(JSON.stringify(site.calls)).not.toContain(value)
  expect(bob.conversation.nodes[0]).toMatchObject({ author: a.author, via: 'to', bcc: null })
  expect(dana.conversation.nodes[0]).toMatchObject({ author: a.author, via: 'bcc', bcc: [d.addr] })
  expect(await b.store.db.getAll('letters_outbox')).toEqual([])
  expect(await d.store.db.getAll('letters_outbox')).toEqual([])
  const [stored] = await heldPath(b.store.db, b.node.ik, cid)
  expect(stored.snapshots).toEqual(root.snapshots)
  expect(stored.quotes?.[0].body).toBe('Use the side entrance')
  expect(await b.store.db.get('letters_box', [b.node.ik, site.selection.cid])).toBeUndefined()
  expect(await a.letters.list()).toEqual([])
  expect(await a.letters.carried(a.node.ik, cid)).toHaveLength(3)
  await waitUntil(
    async () =>
      (await a.letters.carried(a.node.ik, cid)).filter(r => r.status === 'sent').length === 2,
    'forward receipts',
    2500
  )
  expect((await a.letters.carried(a.node.ik, cid)).find(r => r.peer === c.addr)?.status).toBe(
    'waiting'
  )
  await expect(a.letters.carried(b.node.ik, cid)).rejects.toThrow('changed')
  expect(await b.letters.carried(b.node.ik, cid)).toEqual([])
  expect(await a.dms.letterFiles?.entitled(b.node.ik, site.hash)).toBe(true)
  await b.dms.blobs.download(stored.files[0])
  await waitUntil(
    async () => !!(await b.dms.blobs.record(site.hash))?.done,
    'signed snapshot file',
    2500
  )
  expect(await (await b.dms.blobs.file(site.hash))?.text()).toBe('the signed document')
  const reply = b.letters.reply(cid, bob.conversation.nodes[0], 'reply')
  expect(reply.to).toEqual([a.author])
  await b.letters.send({ ...reply, body: 'Received' })
  expect(submitted.at(-1)?.path).toEqual([root.wire])
  expect(submitted.at(-1)?.snapshots).toEqual(root.snapshots)
  expect(submitted.at(-1)?.files).toEqual(['private-upload-token-1'])
  expect((await hashBlob(b.uploaded[0])).h).toBe(site.hash)
  const again = await a.letters.carry(
    { ...draft, parent: cid, cid, to: [b.addr], cc: [], bcc: [], body: 'Correction' },
    site.calls[0].salt,
    a.node.ik,
    a.author
  )
  await waitUntil(
    async () => {
      await a.clock.advance(500)
      return (await b.letters.get(cid)).conversation.nodes.some(m => m.id === again.id)
    },
    'reply to forward',
    2500
  )
  const path = await heldPath(b.store.db, b.node.ik, again.id)
  expect(path.map(m => m.id)).toEqual([cid, again.id])
  expect(path[0].snapshots).toEqual(root.snapshots)
  expect((await d.letters.get(cid)).conversation.nodes).toHaveLength(1)
  // The carrier should need neither its old in-memory selection nor a new
  // hosted submission to deliver the last recipient's copy after a restart.
  a.close()
  const restarted = await peer('Alice', a.db)
  await c.node.setPaused(false)
  await restarted.node.start()
  const copy = await arrived(c, cid)
  expect((await heldPath(c.store.db, c.node.ik, cid))[0].snapshots).toEqual(root.snapshots)
  expect(await restarted.letters.list()).toEqual([])
  expect(site.calls).toHaveLength(1)
  await c.dms.blobs.download(copy.files.get(cid)![0])
  await waitUntil(async () => !!(await c.dms.blobs.record(site.hash))?.done, 'restored file', 2500)
  expect(await (await c.dms.blobs.file(site.hash))?.text()).toBe('the signed document')
})

test('a carrier rejects swapped or modified snapshots and unauthorized files before creating any delivery jobs', async () => {
  const { peer, hostForward } = world()
  const a = await peer('Alice'),
    b = await peer('Bob')
  await a.enable()
  await link(a, b)
  const site = await hostForward(a.mixed)
  const draft = { subject: 'Fwd', body: '', to: [b.addr], cc: [], bcc: [] }
  const send = () => a.letters.carryForward(draft, site.selection, a.node.ik, a.author)
  const forward = a.mixed.forward!
  a.mixed.forward = async req => {
    const result = await forward(req)
    const bytes = fromB64u(result.snapshots![0])
    bytes[bytes.length - 1] ^= 1
    return { ...result, snapshots: [b64u(bytes)] }
  }
  await expect(send()).rejects.toThrow('could not confirm')
  a.mixed.forward = async req => forward({ ...req, files: false })
  await expect(send()).rejects.toThrow('could not confirm')
  a.mixed.forward = forward
  a.mixed.file = async () => new File(['different data'], 'plan.txt')
  await expect(send()).rejects.toThrow('could not confirm')
  a.mixed.file = async () => {
    await a.node.setBadge(null)
    return site.file
  }
  await expect(send()).rejects.toThrow('could not confirm')
  expect(await a.store.db.getAll('letters_outbox')).toEqual([])
  expect(await b.letters.list()).toEqual([])
  expect(await a.dms.letterFiles?.entitled(b.node.ik, site.hash)).toBe(false)
})

test('a device forward uploads the signed snapshot files and exposes no peer addresses or earlier envelope to its carrier', async () => {
  const { peer, submitted } = world()
  const a = await peer('Alice'),
    b = await peer('EarlierHiddenContact'),
    c = await peer('SelectedVisibleContact')
  await a.enable()
  await link(a, b)
  await link(a, c)
  const file = new File(['budget'], 'meeting.txt', { type: 'text/plain' })
  const source = await a.letters.send(
    { subject: 'Earlier', body: 'private note', to: [], cc: [], bcc: [b.addr] },
    [file]
  )
  const [m] = await heldPath(a.store.db, a.node.ik, source.id)
  const selection = {
    cid: source.cid,
    quotes: [
      {
        source: source.id,
        subject: m.core.subject,
        body: m.core.body,
        ts: Number(m.core.ts),
        author: a.addr,
      },
    ],
    includeFiles: true,
  }
  const draft = {
    subject: 'Selected copy',
    body: '',
    to: ['user', c.addr],
    cc: [],
    bcc: ['private'],
  }
  const sent = await a.letters.send(draft, [], a.node.ik, selection)
  const got = await arrived(c, sent.cid)
  const [copy] = await heldPath(c.store.db, c.node.ik, sent.id)
  const submission = submitted[0]
  expect(submission.path).toEqual([])
  expect(submission.bcc).toEqual(['private@' + host])
  expect(submission.files).toEqual(['private-upload-token-1'])
  expect(submission.object).toBe(copy.wire)
  expect(submission.snapshots).toEqual(copy.snapshots!)
  expect((await hashBlob(a.uploaded[0])).h).toBe(copy.files[0].h)
  expect(got.conversation.nodes[0].snapshots?.[0]).toMatchObject({
    source: source.id,
    body: 'private note',
    author: a.addr,
  })
  expect(got.conversation.nodes[0].bcc).toBeNull()
  const object = fromBinary(LetterObjectSchema, fromB64u(submission.object))
  const decoded = [
    object.core,
    object.certs,
    ...submission.snapshots!.map(w => fromBinary(SnapshotSchema, fromB64u(w)).core),
  ]
    .map(w => new TextDecoder().decode(w))
    .join('')
  for (const hidden of [
    b.node.ik,
    c.node.ik,
    'private@',
    'private-upload-token-1',
    'EarlierHiddenContact',
    'SelectedVisibleContact',
  ])
    expect(decoded).not.toContain(hidden)
  expect(await c.store.db.get('letters_objects', [c.node.ik, source.id])).toBeUndefined()
  expect(await c.store.db.getAll('letters_outbox')).toEqual([])
  await a.letters.update(source.cid, 'trash')
  await expect(a.letters.send(draft, [], a.node.ik, selection)).rejects.toThrow(
    'no longer available'
  )
  expect(submitted).toHaveLength(1)
})
