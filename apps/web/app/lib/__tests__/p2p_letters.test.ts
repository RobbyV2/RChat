import { describe, expect, test } from 'bun:test'
import { fromBinary, toBinary } from '@bufbuild/protobuf'
import { own } from './helpers/fixture'
import { waitUntil } from './helpers/test_clock'
import { Hub, makeNode, ManualClock, settle, waitFor } from './p2p_net'
import type { Transport } from '../p2p/node'
import type { Pipe } from '../p2p/session'
import { Dms } from '../p2p/dm'
import { b64u, fromB64u } from '../p2p/canonical'
import { removeP2pDb } from '../p2p/db'
import { LOCAL } from '../p2p/limits'
import { PeerLetters } from '../p2p/letters/adapter'
import { address, blind, readObject } from '../p2p/letters/objects'
import { heldPath } from '../p2p/letters/store'
import { LetterKind, LetterObjectSchema, SnapshotSchema } from '../fed/gen/rchat/fed/v1/letters_pb'
import { selectForward } from '../letters/forward'
import { peerCopy } from '../offline/peer_letters'
import { matchingMessages } from '../offline/letter_copy'
import { pushes, receiver } from '../p2p/letters/frames'
import { selectedSources } from '../p2p/letters/forward'

const world = (capture?: Uint8Array[]) => {
  const hub = new Hub()
  const clock = new ManualClock()
  async function peer(name: string, db?: string) {
    const network = hub.transport()
    const tap = (pipe: Pipe): Pipe => ({
      ...pipe,
      send: data => {
        capture?.push(data.slice())
        pipe.send(data)
      },
    })
    const transport: Transport = {
      listen: (id, open, lost, proof) => network.listen(id, p => open(tap(p)), lost, proof),
      dial: async (...args) => tap(await network.dial(...args)),
    }
    const p = await makeNode(hub, name, { clock, db, transport: capture ? transport : network })
    const dms = new Dms({ ...p, clock })
    const letters = new PeerLetters({
      perMinute: LOCAL.sync.pushPerMin,
      ...p,
      clock,
      files: { dms, enabled: () => true, autoMax: () => 0, keepDetails: () => false },
    })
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
    return { ...p, dms, letters, close, addr: address(p.node.ik) }
  }
  return { hub, clock, peer }
}
type Peer = Awaited<ReturnType<ReturnType<typeof world>['peer']>>
async function link(a: Peer, b: Peer) {
  for (const p of [a, b]) if (p.node.status !== 'online') await p.node.start()
  await a.node.addContact(await b.node.myCard())
  await waitFor(() => b.node.contact(a.node.ik)?.state === 'incoming', 'request', 2000)
  await b.node.accept(a.node.ik)
  await waitFor(
    () => !!a.node.readySessions(b.node.ik).length && !!b.node.readySessions(a.node.ik).length,
    'contact handshake',
    2000
  )
}
const draft = (p: Peer, body = 'private travel details') => ({
  subject: 'Trip',
  body,
  to: [p.addr],
  cc: [],
  bcc: [],
})
const arrived = async (p: Peer, cid: string, n = 1) => {
  await waitUntil(
    async () => (await p.letters.list()).some(t => t.cid === cid && t.count === n),
    'letter delivery',
    2500
  )
  return p.letters.get(cid)
}

describe('P2P Letters over authenticated sessions', () => {
  test('device-signed copies, private envelopes, blind replies and durable read state', async () => {
    const { peer } = world()
    const a = await peer('Alice'),
      b = await peer('Bob'),
      c = await peer('Carol'),
      d = await peer('Dana')
    await link(a, b)
    await link(a, c)
    await link(a, d)
    const { cid, id } = await a.letters.send({ ...draft(b), cc: [c.addr], bcc: [d.addr] })
    const bob = await arrived(b, cid)
    const carol = await arrived(c, cid)
    const dana = await arrived(d, cid)
    expect(bob.conversation.nodes[0]).toMatchObject({
      via: 'to',
      body: 'private travel details',
      bcc: null,
      read: false,
      to: [b.addr],
    })
    expect(JSON.stringify(bob)).not.toContain(d.node.ik)
    expect(carol.conversation.nodes[0].via).toBe('cc')
    expect(dana.conversation.nodes[0].bcc).toEqual([d.addr])
    const reply = d.letters.reply(cid, dana.conversation.nodes[0])
    expect(reply).toMatchObject({ to: [a.addr], bcc: [], cc: [], fellBack: true })
    expect(d.letters.reply(cid, dana.conversation.nodes[0], 'reply').warnings).toContain('bcc')
    await d.letters.send({ ...reply, body: 'Only for you' })
    const alice = await arrived(a, cid, 2)
    expect(alice.conversation.nodes[0].bcc).toEqual([d.addr])
    expect((await b.letters.get(cid)).conversation.nodes).toHaveLength(1)
    const [signed] = await heldPath(b.store.db, b.node.ik, id)
    expect(signed.to).toEqual([blind(signed.core.salt, b.node.ik)])
    expect(new TextDecoder().decode(signed.bytes)).not.toContain(b.node.ik)
    expect(new TextDecoder().decode(signed.bytes)).not.toContain(d.node.ik)
    const obj = fromBinary(LetterObjectSchema, fromB64u(signed.wire))
    obj.seal[5] ^= 1
    expect(() => readObject(b64u(toBinary(LetterObjectSchema, obj)), b.node)).toThrow()
    await b.letters.update(cid, 'read')
    await b.letters.update(cid, 'archive')
    b.close()
    const reopened = await peer('Bob', b.db)
    expect((await reopened.letters.get(cid)).thread).toMatchObject({ unread: 0, folder: 'archive' })
  })

  test('a reply to an intermediate message adds just the selected path and drops removed recipients', async () => {
    const { peer } = world()
    const a = await peer('Alice'),
      b = await peer('Bob'),
      c = await peer('Carol')
    await link(a, b)
    await link(b, c)
    const { cid } = await a.letters.send(draft(b, 'root'))
    const first = (await arrived(b, cid)).conversation.nodes[0]
    const second = await b.letters.send({ ...b.letters.reply(cid, first), body: 'second' })
    const parent = (await arrived(a, cid, 2)).conversation.nodes.find(m => m.id === second.id)!
    await a.letters.send({ ...a.letters.reply(cid, parent), body: 'private future' })
    const middle = (await arrived(b, cid, 3)).conversation.nodes.find(m => m.id === second.id)!
    await b.letters.send({ ...b.letters.reply(cid, middle), to: [c.addr], body: 'fork' })
    const carol = await arrived(c, cid, 3)
    expect(carol.conversation.nodes.map(m => m.body)).toEqual(['root', 'second', 'fork'])
    expect(carol.conversation.nodes.map(m => m.via)).toEqual(['chain', 'chain', 'to'])
    expect((await b.letters.get(cid)).conversation.branches).toHaveLength(2)
    expect((await a.letters.get(cid)).thread.count).toBe(3)
    expect(carol.conversation.nodes[0].author).toBe(a.addr)
  })

  test('resumes the durable outbox after restart and records the acknowledgement', async () => {
    const { peer } = world()
    const a = await peer('Alice'),
      b = await peer('Bob')
    await link(a, b)
    await b.node.setPaused(true)
    const { cid } = await a.letters.send(draft(b))
    expect((await a.letters.get(cid)).deliveries[0].status).toBe('waiting')
    expect(await b.letters.list()).toEqual([])
    a.close()
    const restarted = await peer('Alice', a.db)
    await b.node.setPaused(false)
    await restarted.node.start()
    await arrived(b, cid)
    await waitUntil(
      async () => (await restarted.letters.get(cid)).deliveries[0]?.status === 'sent',
      'ack',
      2000
    )
    await settle()
    expect((await b.letters.get(cid)).thread.unread).toBe(1)
  })

  test('only encrypted data frames cross the contact pipe', async () => {
    const frames: Uint8Array[] = []
    const { peer } = world(frames)
    const a = await peer('Alice'),
      b = await peer('Bob')
    await link(a, b)
    await settle()
    frames.length = 0
    const { cid } = await a.letters.send(draft(b))
    await arrived(b, cid)
    const [message] = await heldPath(a.store.db, a.node.ik, cid)
    expect(a.node.readySessions(b.node.ik)[0].version).toBe(2)
    expect(a.node.readySessions(b.node.ik)[0].protobuf).toBe(true)
    expect(b.node.readySessions(a.node.ik)[0].protobuf).toBe(true)
    expect(frames.length).toBeGreaterThan(2)
    expect(frames.every(f => f[0] === 16)).toBe(true)
    const raw = frames.map(f => new TextDecoder().decode(f)).join('')
    for (const text of [
      'letter_push',
      message.wire.slice(0, 100),
      message.core.body,
      a.node.ik,
      b.node.ik,
    ])
      expect(raw).not.toContain(text)
  })

  test('a queued delivery expires even when the contact reconnects after the retention window', async () => {
    const { peer, clock } = world()
    const a = await peer('Alice'),
      b = await peer('Bob')
    await link(a, b)
    await b.node.setPaused(true)
    const { cid } = await a.letters.send(draft(b), [new File(['plan'], 'plan.txt')])
    const [attachment] = (await a.letters.get(cid)).files.get(cid)!
    expect(await a.dms.letterFiles?.entitled(b.node.ik, attachment.h)).toBe(true)
    clock.t += 31 * 86400_000
    expect(await a.dms.letterFiles?.entitled(b.node.ik, attachment.h)).toBe(false)
    await b.node.setPaused(false)
    await waitUntil(
      async () => (await a.store.db.getAll('letters_outbox'))[0].status === 'expired',
      'expired delivery',
      2000
    )
    expect((await a.letters.get(cid)).deliveries[0].status).toBe('expired')
    expect(await b.letters.list()).toEqual([])
  })

  test('only current contacts can receive and the mailbox is scoped to the identity', async () => {
    const { peer } = world()
    const a = await peer('Alice'),
      b = await peer('Bob')
    await link(a, b)
    await expect(a.letters.send({ ...draft(b), cc: ['bob@host'] })).rejects.toThrow('contacts')
    await expect(a.letters.send({ ...draft(b), parent: 'absent' })).rejects.toThrow('unavailable')
    const { cid } = await a.letters.send(draft(b))
    await arrived(b, cid)
    await b.node.block(a.node.ik)
    await expect(b.letters.send(draft(a))).rejects.toThrow('contacts')
    await b.node.resetIdentity()
    expect(await b.letters.list()).toEqual([])
    await expect(b.letters.get(cid)).rejects.toThrow('unavailable')
    await expect(b.letters.send(draft(a), [], b.addr.slice(4))).rejects.toThrow('changed')
  })
})

test('open holders pass signed copies, Bcc recipients never carry them and unknown authors need acceptance', async () => {
  const { peer } = world()
  const a = await peer('Alice'),
    b = await peer('Bob'),
    c = await peer('Carol'),
    d = await peer('Dana')
  await link(a, b)
  await link(a, c)
  await link(a, d)
  await link(b, c)
  await link(d, c)
  await c.node.setPaused(true)
  const text = 'x'.repeat(500) + 'the rest of this message'
  const { cid } = await a.letters.send({ ...draft(b, text), cc: [c.addr], bcc: [d.addr] })
  await arrived(b, cid)
  await arrived(d, cid)
  expect(await d.store.db.getAll('letters_outbox')).toEqual([])
  expect((await b.store.db.getAll('letters_outbox')).map(j => j.peer)).toEqual([c.node.ik])
  await a.node.setPaused(true)
  await c.node.remove(a.node.ik)
  await c.node.setPaused(false)
  const preview = await arrived(c, cid)
  expect(preview.thread.folder).toBe('requests')
  expect(preview.conversation.nodes[0].body).toBe('x'.repeat(500))
  expect(JSON.stringify(await c.store.db.getAll('letters_objects'))).not.toContain('the rest')
  await expect(c.letters.send({ ...draft(b), parent: cid })).rejects.toThrow('unavailable')
  await c.letters.update(cid, 'accept')
  await waitUntil(
    async () => (await c.letters.get(cid)).thread.folder === 'inbox',
    'accepted copy',
    2000
  )
  const accepted = (await c.letters.get(cid)).conversation.nodes[0]
  expect(accepted).toMatchObject({ body: text, via: 'cc', author: a.addr, bcc: null })
  expect(c.letters.reply(cid, accepted)).toMatchObject({
    to: [b.addr],
    dropped: [{ addr: a.addr, reason: 'unreachable' }],
  })
})

test('letter files use the authenticated bulk pipe and only intended contacts can fetch them', async () => {
  const { peer, hub } = world()
  const a = await peer('Alice'),
    b = await peer('Bob'),
    c = await peer('Carol')
  await link(a, b)
  await link(a, c)
  const file = new File(['a file sent peer to peer'], 'schedule.txt', { type: 'text/plain' })
  const { cid, id } = await a.letters.send(draft(b), [file])
  const got = await arrived(b, cid)
  const [f] = got.files.get(id)!
  expect(f.name).toBe('schedule.txt')
  expect(await a.dms.letterFiles?.entitled(b.node.ik, f.h)).toBe(true)
  expect(await a.dms.letterFiles?.entitled(c.node.ik, f.h)).toBe(false)
  await b.dms.blobs.download(f)
  await waitUntil(async () => !!(await b.dms.blobs.record(f.h))?.done, 'attachment', 2500)
  expect(hub.bulkDials).toBeGreaterThan(0)
  expect(await (await b.dms.blobs.file(f.h))?.text()).toBe(await file.text())
  expect(await c.letters.list()).toEqual([])
})

test('sealed local copies survive device key rotation', async () => {
  const { replacing, replaceDeviceKey } = await import('../p2p/device_rekey')
  const { LOCAL } = await import('../p2p/limits')
  const { peer } = world()
  const a = await peer('Alice'),
    b = await peer('Bob')
  await link(a, b)
  await b.store.sealing.setAll(true)
  const { cid } = await a.letters.send(draft(b))
  await arrived(b, cid)
  const raw = async () =>
    (await b.store.sealing.stored.get('letters_objects', [b.node.ik, cid])) as { wire: Uint8Array }
  expect((await raw()).wire instanceof Uint8Array).toBe(true)
  const before = b.store.sealing.keyOf((await raw()).wire)
  expect(await replaceDeviceKey(b.store, LOCAL.search)).toBe(true)
  await waitUntil(async () => !(await replacing(b.store)), 'rotated key', 2000)
  expect(b.store.sealing.keyOf((await raw()).wire)).not.toEqual(before)
  expect((await b.letters.get(cid)).conversation.nodes[0].body).toBe('private travel details')
})

test('duplicates are idempotent and a third party cannot redirect a copy or claim it was blind', async () => {
  const { peer } = world()
  const a = await peer('Alice'),
    b = await peer('Bob'),
    c = await peer('Carol')
  await link(a, b)
  await link(b, c)
  const { cid } = await a.letters.send(draft(b))
  await arrived(b, cid)
  await b.letters.update(cid, 'read')
  const [m] = await heldPath(a.store.db, a.node.ik, cid)
  const push = (dest: Peer, via: string) => ({
    t: 'letter_push',
    bundle: {
      id: cid,
      to: blind(m.core.salt, dest.node.ik),
      via,
      start: 0,
      objects: [m.wire],
      more: false,
    },
  })
  const old = b.letters.revision()
  await a.node.readySessions(b.node.ik)[0].send(push(b, 'to'))
  await waitFor(() => b.letters.revision() > old, 'duplicate', 2000)
  expect((await b.letters.get(cid)).thread).toMatchObject({ unread: 0, count: 1 })
  await b.node.readySessions(c.node.ik)[0].send(push(c, 'bcc'))
  await waitFor(
    () => c.node.readySessions(b.node.ik)[0]?.struck?.kind === 'unentitled',
    'recipient gate',
    2000
  )
  expect(await c.letters.list()).toEqual([])
})

test('peer rules are local to the receiving identity and act once on each incoming direct copy', async () => {
  const { peer } = world()
  const a = await peer('Alice'),
    b = await peer('Bob')
  await link(a, b)
  const first = { field: 'sender' as const, pattern: a.addr, enabled: true, stop: false }
  await b.letters.saveRules(b.node.ik, [
    { ...first, action: 'pin' },
    { ...first, field: 'subject', pattern: 'trip', action: 'mute' },
    { ...first, field: 'body', pattern: 'Travel', action: 'archive' },
    { ...first, action: 'mark_read', stop: true },
  ])
  const { cid } = await a.letters.send(draft(b))
  const got = await arrived(b, cid)
  expect(got.thread).toMatchObject({ pinned: true, muted: true, folder: 'archive', unread: 0 })
  expect(got.conversation.nodes[0].read).toBe(true)
  expect((await a.letters.get(cid)).thread).toMatchObject({
    pinned: false,
    muted: false,
    folder: 'inbox',
  })
  await b.letters.update(cid, 'unpin')
  await b.letters.update(cid, 'restore')
  await b.letters.saveRules(b.node.ik, [])
  await a.letters.send({ ...draft(b, 'New details'), parent: cid })
  expect((await arrived(b, cid, 2)).thread).toMatchObject({
    pinned: false,
    muted: true,
    folder: 'inbox',
    unread: 1,
  })
  expect(await b.letters.unread()).toBe(0)
  await b.letters.update(cid, 'unmute')
  expect(await b.letters.unread()).toBe(1)
  await b.letters.update(cid, 'trash')
  expect(await b.letters.unread()).toBe(0)
})

test('a multipart path lands as one complete branch, even for a new participant', async () => {
  const { peer, clock } = world()
  const a = await peer('Alice'),
    b = await peer('Bob'),
    c = await peer('Carol')
  await link(a, b)
  await link(b, c)
  const body = '🌎'.repeat(20_000)
  const { cid } = await a.letters.send(draft(b, body))
  await arrived(b, cid)
  const next = await b.letters.send({ ...draft(a, body), parent: cid })
  await arrived(a, cid, 2)
  const last = await b.letters.send({ ...draft(c, body), parent: next.id })
  await settle(100)
  expect(await c.store.db.count('letters_box')).toBe(0)
  await waitUntil(
    async () => {
      await clock.advance(500)
      return (await c.store.db.count('letters_box')) === 3
    },
    'completed multipart delivery',
    2500
  )
  const got = await c.letters.get(cid)
  expect(got.conversation.branches).toEqual([[cid, next.id, last.id]])
  expect(got.thread.unread).toBe(1)
})

test('file cleanup respects other references and expires trashed copies', async () => {
  const { peer, clock } = world()
  const a = await peer('Alice'),
    b = await peer('Bob')
  await link(a, b)
  const file = new File(['shared contents'], 'file.txt', { type: 'text/plain' })
  const { cid, id } = await a.letters.send(draft(b), [file])
  await arrived(b, cid)
  const [att] = (await a.letters.get(cid)).files.get(id)!
  await a.dms.blobs.release([att.h])
  expect(!!(await a.dms.blobs.record(att.h))).toBe(true)
  await a.letters.update(cid, 'trash')
  clock.t += 31 * 86400_000
  expect(await a.letters.list()).toEqual([])
  expect(await a.dms.blobs.record(att.h)).toBeUndefined()
  expect(await a.store.db.count('letters_outbox')).toBe(0)
  expect(await a.store.db.count('letters_objects')).toBe(0)
})

test('a failed send rolls back only its new blobs and queues no partial letter', async () => {
  const { peer } = world()
  const a = await peer('Alice'),
    b = await peer('Bob')
  await link(a, b)
  const existing = new File(['retained'], 'retain.txt')
  const { cid } = await a.letters.send(draft(b), [existing])
  await arrived(b, cid)
  const prior = await a.store.db.getAllKeys('blobs')
  const put = a.dms.blobs.putOwn.bind(a.dms.blobs)
  // Lose the destination after staging a second file but before committing the envelope.
  a.dms.blobs.putOwn = async (...args) => {
    await put(...args)
    if (args[1].h !== prior[0]) await a.node.block(b.node.ik)
  }
  await expect(a.letters.send(draft(b), [existing, new File(['new'], 'new.txt')])).rejects.toThrow(
    'contacts'
  )
  expect(await a.store.db.getAllKeys('blobs')).toEqual(prior)
  expect(await a.store.db.count('letters_objects')).toBe(1)
  expect(await a.store.db.count('letters_outbox')).toBe(1)
})

test('a bad final page cannot land the valid prefix or a different branch', async () => {
  const { peer } = world()
  const a = await peer('Alice'),
    b = await peer('Bob'),
    c = await peer('Carol')
  await link(a, b)
  await link(b, c)
  const { cid } = await a.letters.send(draft(b, 'root'))
  await arrived(b, cid)
  const { id } = await b.letters.send({ ...draft(a, 'private branch'), parent: cid })
  const [root, child] = await heldPath(b.store.db, b.node.ik, id)
  const session = b.node.readySessions(c.node.ik)[0]
  const bundle = { id, via: 'bcc', to: blind(root.core.salt, c.node.ik) }
  await session.send({
    t: 'letter_push',
    bundle: { ...bundle, start: 0, more: true, objects: [root.wire] },
  })
  await session.send({
    t: 'letter_push',
    bundle: { ...bundle, start: 1, more: false, objects: [root.wire, child.wire] },
  })
  await waitFor(
    () => c.node.readySessions(b.node.ik)[0]?.struck?.what === 'letter path',
    'rejected path',
    2000
  )
  expect(await c.store.db.count('letters_objects')).toBe(0)
  expect(await c.store.db.count('letters_box')).toBe(0)
  expect(await c.letters.list()).toEqual([])
})

describe('device-signed plain forwards', () => {
  test('offline search after restart hides blocked quotes while keeping other authors visible', async () => {
    const { peer } = world()
    const a = await peer('Alice'),
      b = await peer('Bob'),
      c = await peer('Carol')
    await link(a, b)
    await link(a, c)
    await link(b, c)
    const root = await a.letters.send(draft(b, 'Hidden station'))
    await arrived(b, root.cid)
    const reply = await b.letters.send({ ...draft(a, 'Visible arrival'), parent: root.id })
    const thread = await b.letters.get(root.cid)
    const selection = selectForward(root.cid, thread.conversation.nodes, reply.id)!
    const sent = await b.letters.send(draft(c, 'Updates'), [], b.node.ik, selection)
    await arrived(c, sent.cid)
    await c.node.block(a.node.ik)
    c.close()
    const reader = await peer('Carol', c.db)
    const copy = await peerCopy(
      reader.store,
      reader.node.ik,
      sent.cid,
      new AbortController().signal
    )
    expect(copy?.messages[0].body).toBe('Updates')
    expect(copy?.messages[0].quotes.map(q => q.body)).toEqual(['Visible arrival'])
    expect(matchingMessages(copy!, 'Hidden station')).toEqual([])
    expect(matchingMessages(copy!, 'Visible arrival')).toHaveLength(1)
  })

  test('a fresh root quotes only selected held messages and keeps blind envelopes private', async () => {
    const { peer } = world()
    const a = await peer('Alice'),
      b = await peer('Bob'),
      c = await peer('Carol'),
      d = await peer('Dana')
    await link(a, b)
    await link(b, c)
    await link(b, d)
    const first = await a.letters.send({ ...draft(b, 'Root'), to: [], bcc: [b.addr] })
    await arrived(b, first.cid)
    const second = await b.letters.send({ ...draft(a, 'The selection'), parent: first.id })
    await arrived(a, first.cid, 2)
    const sibling = await b.letters.send({ ...draft(a, 'Private sibling'), parent: first.id })
    const source = await b.letters.get(first.cid)
    const selection = selectForward(first.cid, source.conversation.nodes, second.id)!
    expect(selection.quotes.map(q => q.body)).toEqual(['Root', 'The selection'])
    const single = { cid: first.cid, quotes: [{ ...selection.quotes[1], body: 'Forged preview' }] }
    await expect(
      selectedSources(
        b.store.db,
        b.node.ik,
        b.node,
        selection,
        undefined,
        undefined,
        () => true,
        true
      )
    ).rejects.toThrow('peer-only author')
    await expect(
      b.letters.send(draft(c), [], b.node.ik, {
        cid: first.cid,
        quotes: [{ ...selection.quotes[0], source: sibling.id }, selection.quotes[1]],
      })
    ).rejects.toThrow('available')
    await expect(
      b.letters.send({ ...draft(c), sealed: true }, [], b.node.ik, single)
    ).rejects.toThrow('sealed')
    const sent = await b.letters.send({ ...draft(c, ''), bcc: [d.addr] }, [], b.node.ik, single)
    const got = await arrived(c, sent.cid)
    const copy = got.conversation.nodes[0]
    expect(sent.id).toBe(sent.cid)
    expect(sent.cid).not.toBe(first.cid)
    expect(copy).toMatchObject({ author: b.addr, parent: null, via: 'to', bcc: null, body: '' })
    expect(copy.snapshots?.map(q => q.body)).toEqual(['The selection'])
    expect(JSON.stringify(got)).not.toContain(d.node.ik)
    expect((await arrived(d, sent.cid)).conversation.nodes[0].via).toBe('bcc')
    await expect(c.letters.get(first.cid)).rejects.toThrow('unavailable')
    const [root] = await heldPath(c.store.db, c.node.ik, sent.id)
    expect(root.core.kind).toBe(LetterKind.FORWARD)
    expect(root.core.share).toHaveLength(1)
    expect(root.core.share).not.toContain(second.id)
    expect(readObject(root.wire, c.node, root.snapshots)).toBeTruthy()
    expect(() => readObject(root.wire, c.node)).toThrow()
    const decoded = fromBinary(SnapshotSchema, fromB64u(root.snapshots![0]))
    decoded.seal[1] ^= 1
    expect(() => readObject(root.wire, c.node, [b64u(toBinary(SnapshotSchema, decoded))])).toThrow()
    const all = await b.letters.send(draft(c, 'Context'), [], b.node.ik, selection)
    const next = await arrived(c, all.cid)
    expect(next.conversation.nodes[0].snapshots?.map(q => q.body)).toEqual([
      'Root',
      'The selection',
    ])
    const [many] = await heldPath(c.store.db, c.node.ik, all.cid)
    expect(() => readObject(many.wire, c.node, [...many.snapshots!].reverse())).toThrow()
    const answer = await c.letters.send({ ...draft(b, 'Reply to forward'), parent: all.id })
    await arrived(b, all.cid, 2)
    const path = await heldPath(b.store.db, b.node.ik, answer.id)
    expect(path.map(m => m.id)).toEqual([all.id, answer.id])
    expect(path[0].snapshots).toEqual(many.snapshots)
    expect((await a.letters.list()).every(t => t.cid === first.cid)).toBe(true)
    await b.letters.update(first.cid, 'trash')
    await expect(b.letters.send(draft(c), [], b.node.ik, single)).rejects.toThrow('available')
    expect((await c.letters.get(sent.cid)).conversation.nodes[0].snapshots?.[0].body).toBe(
      'The selection'
    )
  })

  test('only included files get a new grant, even on a blind copy', async () => {
    const { peer } = world()
    const a = await peer('Alice'),
      b = await peer('Bob'),
      c = await peer('Carol'),
      d = await peer('Dana')
    await link(a, b)
    await link(b, c)
    await link(b, d)
    const sent = await a.letters.send(draft(b, 'File source'), [
      new File(['copy bytes'], 'plans.txt', { type: 'text/plain' }),
    ])
    const original = await arrived(b, sent.cid)
    const [file] = original.files.get(sent.id)!
    await b.dms.blobs.download(file)
    await waitUntil(async () => !!(await b.dms.blobs.record(file.h))?.done, 'source bytes', 2500)
    const selection = selectForward(sent.cid, original.conversation.nodes, sent.id)!
    const text = await b.letters.send(draft(c), [], b.node.ik, selection)
    const noFiles = await arrived(c, text.id)
    expect(noFiles.files.size).toBe(0)
    expect(noFiles.conversation.nodes[0].snapshots?.[0].files).toEqual([])
    expect(await b.dms.letterFiles?.entitled(c.node.ik, file.h)).toBe(false)
    await d.node.setPaused(true)
    const withFiles = await b.letters.send(
      { ...draft(d, ''), to: [], bcc: [d.addr] },
      [],
      b.node.ik,
      { ...selection, includeFiles: true }
    )
    b.close()
    const restarted = await peer('Bob', b.db)
    await d.node.setPaused(false)
    await restarted.node.start()
    const got = await arrived(d, withFiles.cid)
    expect(got.conversation.nodes[0].snapshots?.[0].files?.[0].name).toBe('plans.txt')
    expect(await restarted.dms.letterFiles?.entitled(d.node.ik, file.h)).toBe(true)
    const [copy] = got.files.get(withFiles.id)!
    await d.dms.blobs.download(copy)
    await waitUntil(async () => !!(await d.dms.blobs.record(copy.h))?.done, 'copied bytes', 2500)
    expect(await (await d.dms.blobs.file(copy.h))?.text()).toBe('copy bytes')
    await restarted.node.block(a.node.ik)
    await expect(
      restarted.letters.send(draft(c), [], restarted.node.ik, selection)
    ).rejects.toThrow('available')
  })

  test('snapshot pages must arrive together, and third parties cannot pass a forward', async () => {
    const { peer, clock } = world()
    const a = await peer('Alice'),
      b = await peer('Bob'),
      c = await peer('Carol')
    await link(a, b)
    await link(a, c)
    await link(b, c)
    const text = '🌎'.repeat(20_000)
    const root = await a.letters.send(draft(b, text))
    await arrived(b, root.id)
    const second = await a.letters.send({ ...draft(b, text), parent: root.id })
    await arrived(b, root.cid, 2)
    const last = await a.letters.send({ ...draft(b, text), parent: second.id })
    const original = await a.letters.get(root.id)
    const selection = selectForward(root.id, original.conversation.nodes, last.id)!
    const sent = await a.letters.send({ ...draft(b, ''), cc: [c.addr] }, [], a.node.ik, selection)
    const path = await heldPath(a.store.db, a.node.ik, sent.id)
    const job = (await a.letters.get(sent.id)).deliveries.find(j => j.peer === c.node.ik)!
    const pages = [...pushes(path, job)]
    expect(pages.length).toBeGreaterThan(1)
    const read = receiver(c.node, clock, 600)
    const author = c.node.readySessions(a.node.ik)[0]
    const other = c.node.readySessions(b.node.ik)[0]
    await expect(read(pages.at(-1)!, author)).rejects.toThrow()
    for (const page of pages.slice(0, -1)) expect(await read(page, author)).toBeNull()
    const complete = await read(pages.at(-1)!, author)
    expect(typeof complete === 'object' && complete?.path[0].quotes?.length).toBe(3)
    for (const page of pages.slice(0, -1)) expect(await read(page, other)).toBeNull()
    await expect(read(pages.at(-1)!, other)).rejects.toThrow()
    await waitUntil(
      async () => {
        await clock.advance(500)
        return !!(await c.store.db.get('letters_box', [c.node.ik, sent.id]))
      },
      'forward pages',
      3000
    )
    expect((await c.letters.get(sent.id)).conversation.nodes[0].snapshots).toHaveLength(3)
    expect((await b.store.db.getAll('letters_outbox')).filter(j => j.id === sent.id)).toHaveLength(
      0
    )
  })
})
