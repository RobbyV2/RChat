import 'fake-indexeddb/auto'
import { describe, expect, test } from 'bun:test'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { openDB } from 'idb'
import { AREAS, assetPath, filesOf, vectorText } from '../../../scripts/p2p_vectors/areas'
import { layoutOf } from '../../../scripts/p2p_vectors/records'
import { fromB64u } from '../p2p/canonical'
import { dbVersion, P2pStore, type EventRecord } from '../p2p/db'
import { inflateRaw } from '../p2p/inflate'
import { LOCAL } from '../p2p/limits'
import { heldPath } from '../p2p/letters/store'
import {
  filesHead,
  importFiles,
  kdfBounds,
  open,
  summarize,
  unlockP2p,
  unlockP2pWithFiles,
  writeFiles,
  type P2pSection,
} from '../p2p/transfer'
import { isRecord } from '../bytes'
import { recordedDiagnostics } from './helpers/logs'
import { aclVectors } from './p2p_vectors_acl'
import { checkpointVectors } from './p2p_vectors_checkpoint'
import { protectionVectors } from './p2p_vectors_protection'
import { visibilityVectors } from './p2p_vectors_visibility'

// assets/p2p/*.json hold what this build's P2P protocol code makes of fixed inputs. Every file
// but the stored records is made again here and must not have changed; `UPDATE_FIXTURES=1`
// writes them instead.

const UPDATE = process.env.UPDATE_FIXTURES === '1'

// The areas whose data is made with fresh keys: written once, and read back below.
const KEPT = ['records']
// Checked by its own suite.
const ELSEWHERE = ['chain']

const read = (file: string) => readFileSync(assetPath(file), 'utf8')
const json = <T>(file: string) => JSON.parse(read(file)) as T

describe('P2P vectors', () => {
  for (const area of Object.keys(AREAS).filter(a => !KEPT.includes(a) && !ELSEWHERE.includes(a)))
    test(`assets/p2p/${area}.json is what this build makes`, async () => {
      // A session script has a message handler fail on purpose.
      let made: unknown
      await recordedDiagnostics('error', async () => {
        made = await AREAS[area]()
      })
      for (const [file, content] of Object.entries(filesOf(area, made))) {
        const text = await vectorText(file, content)
        if (UPDATE) writeFileSync(assetPath(file), text)
        expect(read(file) === text).toBe(true)
      }
    }, 300_000)

  test('assets/p2p/acl.json is what this build makes', () => {
    const text = `${JSON.stringify(aclVectors())}\n`
    if (UPDATE) writeFileSync(assetPath('acl'), text)
    expect(read('acl') === text).toBe(true)
    const { traces } = json<{ traces: { batch_equal: boolean; verdicts: string[] }[] }>('acl')
    expect(traces.length).toBeGreaterThanOrEqual(100)
    expect(traces.every(t => t.batch_equal)).toBe(true)
    const verdicts = new Set(traces.flatMap(t => t.verdicts))
    for (const v of ['A', 'R:parent', 'R:forked', 'R:seen']) expect(verdicts).toContain(v)
  }, 300_000)

  test('assets/p2p/checkpoint.json is what this build makes', () => {
    const text = `${JSON.stringify(checkpointVectors())}\n`
    if (UPDATE) writeFileSync(assetPath('checkpoint'), text)
    expect(read('checkpoint') === text).toBe(true)
    const { forms, transfer } = json<{
      forms: unknown[]
      transfer: { cases: { parsed: boolean; refused: string | null }[] }
    }>('checkpoint')
    expect(forms.length).toBeGreaterThanOrEqual(100)
    const refused = new Set(transfer.cases.map(c => (c.parsed ? c.refused : 'parse')))
    for (const r of [null, 'impl', 'srv', 'signer', 'sig', 'records', 'frontier', 'front', 'parse'])
      expect(refused).toContain(r)
  }, 300_000)

  test('assets/p2p/visibility.json is what this build makes', () => {
    const text = `${JSON.stringify(visibilityVectors())}\n`
    if (UPDATE) writeFileSync(assetPath('visibility'), text)
    expect(read('visibility') === text).toBe(true)
    const { universes } = json<{
      universes: { events: { hidden?: { why: string } }[] }[]
    }>('visibility')
    expect(universes.length).toBeGreaterThanOrEqual(100)
    const why = new Set(universes.flatMap(u => u.events.map(e => e.hidden?.why ?? 'shown')))
    for (const w of ['shown', 'fork', 'revoked', 'removed', 'redacted', 'slow', 'off', 'wipe'])
      expect(why).toContain(w)
  }, 300_000)

  test('assets/p2p/protection.json is what this build makes', () => {
    const text = `${JSON.stringify(protectionVectors())}\n`
    if (UPDATE) writeFileSync(assetPath('protection'), text)
    expect(read('protection') === text).toBe(true)
    const { worlds } = json<{ worlds: { protection: { ids: Record<string, { st: string }> } }[] }>(
      'protection'
    )
    const states = new Set(worlds.flatMap(w => Object.values(w.protection.ids).map(k => k.st)))
    expect([...states].sort()).toEqual(['frozen', 'protected', 'void'])
  }, 300_000)

  test('every area names refusals of malformed input and input of a newer version', () => {
    const texts = Object.keys(AREAS)
      .filter(a => !KEPT.includes(a))
      .map(a => [a, read(a)] as const)
    for (const area of ['events', 'frames', 'handshake', 'session', 'signal', 'cards', 'content'])
      expect(texts.find(([a]) => a === area)?.[1]).toContain('does not know')
  })
})

type Stored = { key: unknown; value: unknown }
interface Records {
  v: number
  db_version: number
  layout: unknown
  members: Record<string, { ik: string; name: string; stores: Record<string, Stored[]> }>
  made: {
    letter: string
    dm_messages: { sealed: string }
    sealed_messages: { first: string }
    server_messages: { first: string }
  }
}

// A value of the records file as it was stored.
const decode = async (x: unknown): Promise<unknown> => {
  if (Array.isArray(x)) return Promise.all(x.map(decode))
  if (!isRecord(x)) return x
  const keys = Object.keys(x)
  if (keys.length === 1) {
    if (typeof x.$bytes === 'string') return fromB64u(x.$bytes)
    if (typeof x.$buffer === 'string') return fromB64u(x.$buffer).buffer
    if (x.$undefined === true) return undefined
    if (typeof x.$number === 'string') return Number(x.$number)
    if (typeof x.$key === 'string')
      return crypto.subtle.importKey('raw', fromB64u(x.$key) as BufferSource, 'AES-GCM', false, [
        'encrypt',
        'decrypt',
      ])
    if (isRecord(x.$blob))
      return new Blob([fromB64u(x.$blob.bytes as string) as BlobPart], {
        type: x.$blob.type as string,
      })
  }
  const out: Record<string, unknown> = {}
  for (const k of keys) out[k] = await decode(x[k])
  return out
}

describe('the stored records of assets/p2p/records.json', () => {
  if (UPDATE)
    test('are written when asked', async () => {
      const files = filesOf('records', await AREAS.records())
      for (const [file, made] of Object.entries(files))
        writeFileSync(assetPath(file), await vectorText(file, made))
    }, 300_000)

  test('are of the layout this build makes', async () => {
    expect(existsSync(assetPath('records'))).toBe(true)
    const records = json<Records>('records')
    expect(records.db_version).toBe(dbVersion())
    const store = await P2pStore.create(`vectors-layout-${Math.random()}`)
    const layout = layoutOf(store)
    expect(records.layout).toEqual(JSON.parse(JSON.stringify(layout)))
    store.close()
    // Between them the members hold records of every store but the dropped events.
    const members = Object.values(records.members)
    for (const member of members)
      expect(Object.keys(member.stores).sort()).toEqual(Object.keys(layout).sort())
    for (const name of Object.keys(layout))
      expect([name, members.some(m => m.stores[name].length > 0)]).toEqual([
        name,
        name !== 'dropped',
      ])
  })

  test('open in this build, sealed ones with the device key beside them', async () => {
    const records = json<Records>('records')
    for (const [who, m] of Object.entries(records.members)) {
      const name = `vectors-records-${who}-${Math.random()}`
      ;(await P2pStore.create(name)).close()
      const raw = await openDB(name)
      for (const [storeName, rows] of Object.entries(m.stores)) {
        const tx = raw.transaction(storeName, 'readwrite')
        const keyed = tx.store.keyPath !== null
        for (const row of rows) {
          const value = await decode(row.value)
          await (keyed ? tx.store.put(value) : tx.store.put(value, row.key as IDBValidKey))
        }
        await tx.done
      }
      raw.close()
      const store = (await P2pStore.open(name))!
      expect((await store.self())?.profile.name).toBe(m.name)
      const events = (await store.db.getAll('events')) as EventRecord[]
      expect(events.length).toBe(m.stores.events.length)
      expect(events.filter(e => e.unreadable)).toEqual([])
      const sealed = m.stores.events.filter(
        e =>
          isRecord((e.value as EventRecord).wire) && '$bytes' in (e.value as { wire: object }).wire
      )
      expect(sealed.length).toBeGreaterThanOrEqual(4)
      const body = async (id: string) =>
        ((await store.event(id))?.wire.c as { body?: string } | null)?.body
      expect(await body(records.made.dm_messages.sealed)).toBe('a sealed secret')
      expect(await body(records.made.sealed_messages.first)).toBe('sealed secretword')
      expect(await body(records.made.server_messages.first)).toBe('welcome plainword')
      if (who === 'alice') {
        const cid = records.made.letter
        const [letter] = await heldPath(store.db, m.ik, cid)
        expect(letter.core.body).toBe('Bring the seed packets.')
        expect((await store.db.get('letters_threads', [m.ik, cid]))?.pinned).toBe(true)
        const peer = records.members.bob.ik
        expect(await store.db.get('letters_outbox', [m.ik, cid, peer])).toMatchObject({
          status: 'waiting',
          via: 'to',
        })
        expect((await store.db.get('kept', 'kept-garden'))?.identity.ik).toBe(m.ik)
      }
      store.close()
    }
  }, 120_000)

  test('the account file beside them opens with its passphrase', async () => {
    const move = json<{
      pass: string
      kdf: { m: number; t: number; p: number }
      section: P2pSection
      files: string
      files_key: { id: string; salt: string }
      lines: string[]
      opened: { id: string; schema: number; summary: unknown; stores: Record<string, number> }
      refused: Record<string, string>
    }>('move')
    const lim = { ...LOCAL, transfer: { ...LOCAL.transfer, kdfMinM: 1024, kdfMinT: 1, kdfMinP: 1 } }
    const plain = await open(move.section, move.pass, kdfBounds(lim.transfer))
    const text = new TextDecoder().decode(inflateRaw(plain, 64 * 1024 * 1024))
    expect(text.split('\n').filter(Boolean)).toEqual(move.lines)
    const trailer = new Blob([fromB64u(move.files) as BlobPart])
    expect(await filesHead(trailer)).toEqual(move.files_key)
    const { dump, files } = await unlockP2pWithFiles(move.section, move.pass, move.files_key, lim)
    const target = await P2pStore.create(`vectors-move-${Math.random()}`)
    try {
      const result = await importFiles(target.db, trailer, files)
      expect(result.complete).toBe(true)
      expect(result.skipped).toBe(0)
      expect(result.files).toBeGreaterThan(0)
      const parts: Uint8Array[] = []
      await writeFiles(target.db, files, async part => {
        parts.push(part)
      })
      expect(Buffer.concat(parts).toString('base64url') === move.files).toBe(true)
    } finally {
      target.close()
    }
    expect(dump.id).toBe(move.opened.id)
    expect(dump.schema).toBe(move.opened.schema)
    expect(dump.schema).toBe(dbVersion())
    expect(move.opened.stores).toMatchObject({
      kept: 1,
      letters_box: 1,
      letters_objects: 1,
      letters_outbox: 1,
      letters_threads: 1,
    })
    expect(JSON.parse(JSON.stringify(summarize(dump)))).toEqual(move.opened.summary)
    expect(Object.fromEntries([...dump.stores].map(([n, rows]) => [n, rows.length]))).toEqual(
      move.opened.stores
    )
    const failure = await unlockP2p(move.section, `${move.pass}!`, lim).then(
      () => null,
      (e: Error) => e.message
    )
    expect(failure).toBe(move.refused.wrong_passphrase)
  }, 120_000)
})
