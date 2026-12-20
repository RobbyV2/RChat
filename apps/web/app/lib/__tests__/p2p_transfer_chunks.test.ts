import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import type { Carried } from '../p2p/acl_room'
import type { ServerCtx } from '../p2p/server/context'
import type { Rt } from '../p2p/server/rt'
import { migrateArrived, migrateChunks, migratedOf, readMigrated } from '../p2p/server/transfer'

const chunk = (kind: string, list: unknown[] = [], n = 0, of = 1) => ({ kind, list, n, of })
const record = (chunk: unknown, sender = 'owner') => ({ sender, wire: { c: { chunk } } })
const rows = [record(chunk('members', ['a'])), record(chunk('bans')), record(chunk('marks'))]
const reader = (getAllFromIndex: () => Promise<unknown[]>) => {
  const rt = {} as Rt
  return {
    db: { getAllFromIndex },
    local: { server: { migratePer: 2 } },
    ensureRt: () => rt,
    sumOf: () => ({ owners: ['owner'] }),
  } as unknown as ServerCtx
}

test('only a complete numbered sequence of owner chunks can finish a transfer', async () => {
  const load = (parts: unknown[]) =>
    readMigrated(
      reader(async () => parts),
      'new'
    )
  for (const n of [-1, 1, 2]) {
    expect(await load([...rows.slice(1), record(chunk('members', ['a'], n, 1))])).toBeNull()
  }
  expect(await load([...rows.slice(1), record(chunk('members', [], 0, 0))])).toBeNull()
  expect(await load([...rows, record(chunk('done', [], 0, 2))])).toMatchObject({ done: false })
  expect(await load([...rows, record(chunk('done'), 'guest')])).toMatchObject({ done: false })
  expect(await load([...rows, record(chunk('done'))])).toMatchObject({ done: true })
})

test('a chunk arriving during a read invalidates its old result before caching it', async () => {
  let calls = 0
  const cx = reader(async () => (++calls === 1 ? rows : [...rows, record(chunk('done'))]))
  const pending = migratedOf(cx, 'new')
  migrateArrived(cx, cx.ensureRt('new'))
  expect((await pending)?.done).toBe(true)
  expect((await migratedOf(cx, 'new'))?.done).toBe(true)
  expect(calls).toBe(2)
})

test('carry chunks keep empty lists, sorted members and the last content mark per device', async () => {
  const cx = reader(async () => [
    { layer: 'c', dev: 'b', dseq: 2 },
    { layer: 'c', dev: 'a', dseq: 5 },
    { layer: 'c', dev: 'b', dseq: 9 },
    { layer: 'a', dev: 'a', dseq: 8 },
  ])
  const chunks = await migrateChunks(cx, 'old', {
    members: ['c', 'b', 'a'],
    bans: [],
  } as unknown as Carried)
  expect(chunks).toEqual([
    chunk('members', ['a', 'b'], 0, 2),
    chunk('members', ['c'], 1, 2),
    chunk('bans'),
    chunk('marks', [
      ['b', 9],
      ['a', 5],
    ]),
  ])
  expect(
    await readMigrated(
      reader(async () => chunks.map(c => record(c)).reverse()),
      'new'
    )
  ).toEqual({
    members: ['a', 'b', 'c'],
    bans: [],
    marks: { a: 5, b: 9 },
    done: false,
  })
})
