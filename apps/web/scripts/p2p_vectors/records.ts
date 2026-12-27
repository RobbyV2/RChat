// The stored form of P2P data: the layout of the database and the records of every store as two
// members hold them after a conversation, a letter, servers, files, scheduled messages and a report,
// with one server and the conversation stored sealed. The data is made once and kept: its keys
// and nonces are fresh on every run.
import {
  general,
  joinWithCode,
  makeMember,
  pump,
  stopAll,
  type Member,
} from '../../app/lib/__tests__/p2p_server_net'
import { Hub, ManualClock, settle } from '../../app/lib/__tests__/p2p_net'
import { queueLetter } from '../../app/lib/__tests__/helpers/queued_letter'
import { b64u } from '../../app/lib/p2p/canonical'
import { dbVersion, type P2pStore } from '../../app/lib/p2p/db'
import { hashBytes } from '../../app/lib/p2p/hashing'
import { inflateRaw } from '../../app/lib/p2p/inflate'
import { DeviceSchedule } from '../../app/lib/p2p/scheduled'
import {
  exportP2pWithFiles,
  kdfBounds,
  open,
  parseDump,
  summarize,
  summaryText,
  unlockP2p,
  writeFiles,
  EXCLUDED,
  FILES_MAGIC,
  type Kdf,
} from '../../app/lib/p2p/transfer'
import { LOCAL } from '../../app/lib/p2p/limits'
import { madeHere } from '../../app/lib/photo_details'
import { AT, patternBytes } from './fixed'

type Raw = {
  objectStoreNames: Iterable<string>
  transaction(name: string): {
    store: {
      keyPath: string | string[] | null
      autoIncrement: boolean
      indexNames: Iterable<string>
      index(name: string): { keyPath: string | string[]; multiEntry: boolean; unique: boolean }
    }
  }
  getAllKeys(store: string): Promise<unknown[]>
  getAll(store: string): Promise<unknown[]>
}

const rawOf = (store: P2pStore) => store.sealing.stored as unknown as Raw

// The stores, key paths and indexes of a database, by name.
export const layoutOf = (store: P2pStore) => {
  const raw = rawOf(store)
  return Object.fromEntries(
    [...raw.objectStoreNames].sort().map(name => {
      const s = raw.transaction(name).store
      return [
        name,
        {
          key_path: s.keyPath,
          auto_increment: s.autoIncrement,
          indexes: Object.fromEntries(
            [...s.indexNames].sort().map(ix => {
              const i = s.index(ix)
              return [ix, { key_path: i.keyPath, multi_entry: i.multiEntry, unique: i.unique }]
            })
          ),
        },
      ]
    })
  )
}

// A stored value as JSON: bytes as {"$bytes"}, a file as {"$blob"}, a device key as {"$key"}
// (its raw bytes), a missing value as {"$undefined"}, and numbers JSON has no form for as
// {"$number"}.
export const encode = async (x: unknown): Promise<unknown> => {
  if (x === undefined) return { $undefined: true }
  if (x === null || typeof x === 'boolean' || typeof x === 'string') return x
  if (typeof x === 'number')
    return Number.isFinite(x) && !Object.is(x, -0) ? x : { $number: String(x) }
  if (x instanceof Uint8Array) return { $bytes: b64u(x) }
  if (x instanceof ArrayBuffer) return { $buffer: b64u(new Uint8Array(x)) }
  if (x instanceof Blob)
    return { $blob: { type: x.type, bytes: b64u(new Uint8Array(await x.arrayBuffer())) } }
  if (x instanceof CryptoKey)
    return { $key: b64u(new Uint8Array(await crypto.subtle.exportKey('raw', x))) }
  if (Array.isArray(x)) return Promise.all(x.map(encode))
  if (typeof x === 'object') {
    const out: Record<string, unknown> = {}
    for (const [k, v] of Object.entries(x)) out[k] = await encode(v)
    return out
  }
  throw new Error(`a stored ${typeof x}`)
}

const dump = async (m: Member) => {
  const raw = rawOf(m.store)
  const stores: Record<string, { key: unknown; value: unknown }[]> = {}
  for (const name of [...raw.objectStoreNames].sort()) {
    const keys = await raw.getAllKeys(name)
    const values = await raw.getAll(name)
    stores[name] = []
    for (let i = 0; i < keys.length; i += 1)
      stores[name].push({ key: await encode(keys[i]), value: await encode(values[i]) })
  }
  return stores
}

const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]

const fileOf = async (seed: number, size: number, name: string) => {
  const data = patternBytes(seed, size)
  data.set(PNG)
  const h = await hashBytes(data)
  return {
    data,
    hashed: h,
    att: { h: h.h, size: h.size, blocks: h.blocks.length, name, mime: 'image/png' },
  }
}

const befriend = async (clock: ManualClock, a: Member, b: Member) => {
  await a.node.addContact(await b.node.myCard())
  await pump(clock, () => b.node.contact(a.node.ik)?.state === 'incoming', 'request')
  await b.node.accept(a.node.ik)
  await pump(clock, () => a.node.contact(b.node.ik)?.state === 'mutual', 'mutual')
  await a.dms.open(b.node.ik)
  await b.dms.open(a.node.ik)
}

// Device keys are made so their bytes can be written beside what they sealed.
const extractableKeys = () => {
  const real = crypto.subtle.generateKey.bind(crypto.subtle) as (
    alg: unknown,
    extractable: boolean,
    uses: KeyUsage[]
  ) => Promise<unknown>
  Object.defineProperty(crypto.subtle, 'generateKey', {
    value: (alg: unknown, _extractable: boolean, uses: KeyUsage[]) => real(alg, true, uses),
    configurable: true,
  })
  return () =>
    Object.defineProperty(crypto.subtle, 'generateKey', { value: real, configurable: true })
}

const PASS = 'correct horse battery staple'
const KDF: Kdf = { alg: 'argon2id', m: 1024, t: 1, p: 1 }

// The account file of a member: the sealed dump of its stores and the files that follow it,
// with the passphrase and what opening it gives.
const moveOf = async (m: Member, now: number) => {
  const lim = {
    ...LOCAL,
    transfer: { ...LOCAL.transfer, kdfMinM: 1024, kdfMinT: 1, kdfMinP: 1 },
  }
  const { section, files } = await exportP2pWithFiles(m.store.db, PASS, KDF, now)
  const parts: Uint8Array[] = []
  await writeFiles(m.store.db, files, async part => void parts.push(part))
  const trailer = Buffer.concat(parts)
  const plain = await open(section, PASS, kdfBounds(lim.transfer))
  const dump = await parseDump(plain, lim)
  const text = new TextDecoder().decode(inflateRaw(plain, 64 * 1024 * 1024))
  const failure = async (run: () => Promise<unknown>) =>
    run().then(
      () => null,
      (e: unknown) => (e instanceof Error ? e.message : String(e))
    )
  return {
    v: 1,
    pass: PASS,
    kdf: KDF,
    section,
    excluded: [...EXCLUDED].sort(),
    // The dump as its lines: a header, then one line per record.
    lines: text.split('\n').filter(Boolean),
    deflated: b64u(plain),
    files_magic: FILES_MAGIC,
    files_key: { id: files.id, salt: files.salt },
    files: b64u(trailer),
    opened: {
      id: dump.id,
      schema: dump.schema,
      at: dump.at,
      skipped: dump.skipped,
      stores: Object.fromEntries([...dump.stores].map(([name, rows]) => [name, rows.length])),
      summary: summarize(dump),
      summary_text: summaryText(summarize(dump)),
    },
    refused: {
      wrong_passphrase: await failure(() => unlockP2p(section, `${PASS}!`, lim)),
      weak_kdf: await failure(() => unlockP2p(section, PASS, LOCAL)),
      changed: await failure(() =>
        unlockP2p({ ...section, kdf: { ...section.kdf, t: 2 } }, PASS, lim)
      ),
    },
  }
}

export const recordsVectors = async () => {
  const restore = extractableKeys()
  try {
    const clock = new ManualClock()
    clock.t = AT
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const layout = layoutOf(a.store)

    // A conversation: messages both ways, a reply, an edit, a reaction, a pin, a deleted
    // message, a file, a call line, then stored sealed.
    await befriend(clock, a, b)
    const aw = await a.dms.room(a.dms.roomFor(b.node.ik))
    const bw = await b.dms.room(b.dms.roomFor(a.node.ik))
    const m1 = await a.dms.send(aw, { body: 'hello bob' })
    await pump(clock, async () => (await b.store.event(m1)) !== undefined, 'bob has the first')
    const m2 = await b.dms.send(bw, { body: 'hi alice', reply: m1 })
    await pump(clock, async () => (await a.store.event(m2)) !== undefined, 'alice has the reply')
    await a.dms.edit(aw, m1, 'hello bob!')
    await b.dms.react(bw, m1, '\u{1f44d}', true)
    await a.dms.pin(aw, m1, true)
    const gone = await a.dms.send(aw, { body: 'never mind' })
    await a.dms.redact(aw, gone)
    const dmFile = await fileOf(3, 5000, 'photo.png')
    await a.dms.blobs.putOwn(madeHere(new Blob([dmFile.data as BlobPart])), dmFile.hashed)
    const withFile = await a.dms.send(aw, { body: 'a photo', att: [dmFile.att] })
    await pump(
      clock,
      async () => (await b.store.event(withFile)) !== undefined,
      'bob has the photo message'
    )
    void b.dms.blobs.download(dmFile.att)
    await pump(
      clock,
      async () => (await b.store.db.get('blobs', dmFile.att.h))?.done === true,
      'bob has the photo'
    )
    await a.dms.logCall(aw, { id: b64u(patternBytes(9, 16)), video: false, outcome: 'missed' })
    await a.dms.setStore(aw.id, true)
    await pump(
      clock,
      () => a.store.sealing.room(aw.id) && b.store.sealing.room(aw.id),
      'the conversation is sealed'
    )
    const sealedDm = await b.dms.send(bw, { body: 'a sealed secret' })
    await pump(
      clock,
      async () => (await a.store.event(sealedDm)) !== undefined,
      'alice has the sealed message'
    )

    // A server: a code, a join, messages, a thread, a reaction, a file, a report.
    const room = await a.servers.create('Garden')
    const ch = general(a, room)
    await joinWithCode(clock, a, room, b)
    const has = (m: Member, id: string) => async () => (await m.store.event(id)) !== undefined
    const s1 = await a.servers.messages.send(room, { ch, body: 'welcome plainword' })
    await pump(clock, has(b, s1), 'bob has the welcome')
    const s2 = await b.servers.messages.send(room, { ch, body: 'thanks', reply: s1 })
    await pump(clock, has(a, s2), 'alice has the thanks')
    const t1 = await b.servers.messages.send(room, { ch, body: 'in a thread', thread: s1 })
    await pump(clock, has(a, t1), 'alice has the thread reply')
    await a.servers.messages.react(room, s2, '\u{1f389}', true)
    await a.servers.messages.edit(room, s1, 'welcome, plainword')
    const sFile = await fileOf(5, 3000, 'plan.png')
    await a.dms.blobs.putOwn(madeHere(new Blob([sFile.data as BlobPart])), sFile.hashed, room)
    const s3 = await a.servers.messages.send(room, { ch, body: 'the plan', att: [sFile.att] })
    await pump(clock, has(b, s3), 'bob has the plan message')
    void b.dms.blobs.download(sFile.att)
    await pump(
      clock,
      async () => (await b.store.db.get('blobs', sFile.att.h))?.done === true,
      'bob has the plan'
    )
    await b.servers.reports.report(room, { kind: 'message', id: s3, ch }, 'spam', 'a note')
    await pump(
      clock,
      async () => (await a.servers.reports.reportsOf(room)).length === 1,
      'alice has the report'
    )

    // A second server, stored sealed, with a sealed file.
    const vault = await a.servers.create('Vault')
    const vch = general(a, vault)
    await joinWithCode(clock, a, vault, b)
    await a.servers.setStore(vault, true)
    await pump(
      clock,
      () => a.store.sealing.room(vault) && b.store.sealing.room(vault),
      'the vault is sealed'
    )
    const v1 = await a.servers.messages.send(vault, { ch: vch, body: 'sealed secretword' })
    await pump(clock, has(b, v1), 'bob has the sealed message')
    const vFile = await fileOf(8, 2500, 'sealed.png')
    await a.dms.blobs.putOwn(madeHere(new Blob([vFile.data as BlobPart])), vFile.hashed, vault)
    const v2 = await a.servers.messages.send(vault, {
      ch: vch,
      body: 'a sealed file',
      att: [vFile.att],
    })
    await pump(clock, has(b, v2), 'bob has the sealed file message')
    void b.dms.blobs.download(vFile.att)
    await pump(
      clock,
      async () => (await b.store.db.get('blobs', vFile.att.h))?.done === true,
      'bob has the sealed file'
    )

    // Messages scheduled on this device: one in the plain server, one in the sealed one.
    const sch = new DeviceSchedule({
      db: a.store.db,
      clock,
      post: async () => 'unsent',
      sentSince: async () => false,
      onChange: () => {},
    })
    await sch.start()
    await sch.add(`${room}/${ch}`, {
      body: 'later',
      at: clock.now() + 3_600_000,
      reply: s1,
      quiet: true,
    })
    await sch.add(`${vault}/${vch}`, { body: 'later and sealed', at: clock.now() + 7_200_000 })
    await sch.stop()

    // Both a DM and a letter wait for the recipient to come back online.
    hub.crash(b.node.peerId)
    await settle()
    const waiting = await a.dms.send(aw, { body: 'are you there?' })
    const letter = await queueLetter(a, b.node.ik, clock)
    await a.store.putKept({
      id: 'kept-garden',
      identity: { local: 'main', ik: a.node.ik, name: a.name, epoch: 0 },
      account: 'alice@chat.example',
      room,
      kind: 'server',
      name: 'Garden',
      owners: [a.node.ik],
      generation: 1,
      state: 'active',
      keepAll: [],
      started: clock.now(),
      synced: null,
      held: 0,
      bytes: 0,
    })
    await settle()

    const move = await moveOf(a, clock.now())
    const out = {
      v: 1,
      db_version: dbVersion(),
      layout,
      at: AT,
      members: {
        alice: { ik: a.node.ik, name: 'Alice', stores: await dump(a) },
        bob: { ik: b.node.ik, name: 'Bob', stores: await dump(b) },
      },
      // What the scenario made, for readers to find.
      made: {
        letter,
        dm: aw.id,
        dm_messages: {
          first: m1,
          reply: m2,
          redacted: gone,
          with_file: withFile,
          sealed: sealedDm,
          waiting,
        },
        server: room,
        channel: ch,
        server_messages: { first: s1, reply: s2, thread_reply: t1, with_file: s3 },
        sealed_server: vault,
        sealed_channel: vch,
        sealed_messages: { first: v1, with_file: v2 },
        files: {
          dm: { ...dmFile.att, seed: 3 },
          server: { ...sFile.att, seed: 5 },
          sealed: { ...vFile.att, seed: 8 },
        },
      },
    }
    stopAll()
    await settle()
    return { $files: { records: out, move } }
  } finally {
    restore()
  }
}
