import { expect, test } from 'bun:test'
import { forceCloseDatabase, IDBFactory, IDBVersionChangeEvent } from 'fake-indexeddb'
import { webRecordsOn } from '../platform/web_records'
import { privateRecords } from '../platform/web_storage'

const name = 'rchat_reminders:test'
const records = (database: () => IDBOpenDBRequest) =>
  privateRecords({
    database,
    id: name => name,
    open: () => new Map(),
    seal: () => new Uint8Array(),
  }).open(name)

const tracked = () => {
  const factory = new IDBFactory()
  const open = factory.open.bind(factory)
  const connections: IDBDatabase[] = []
  factory.open = (name, version) => {
    const request = open(name, version)
    request.addEventListener('success', () => connections.push(request.result))
    return request
  }
  return { factory, connections }
}

for (const kind of ['public', 'private']) {
  test(`${kind} records reopen once after a forced close`, async () => {
    const { factory, connections } = tracked()
    const table =
      kind === 'public'
        ? webRecordsOn(() => factory).open(name)
        : records(() => factory.open(name, 1))
    try {
      expect(await table.count()).toBe(0)
      const db = connections[0]
      const closed = new Promise<void>(resolve => db.addEventListener('close', () => resolve()))
      forceCloseDatabase(db as unknown as Parameters<typeof forceCloseDatabase>[0])
      await closed
      expect(await Promise.all([table.count(), table.count()])).toEqual([0, 0])
      expect(connections).toHaveLength(2)
    } finally {
      for (const db of connections) db.close()
    }
  })
}

test('a transient open failure does not disable private records', async () => {
  const { factory, connections } = tracked()
  let attempts = 0
  const table = records(() => {
    if (++attempts === 1) throw new Error('Unavailable')
    return factory.open(name, 1)
  })
  try {
    expect(await table.durable()).toBe(false)
    expect(await Promise.all([table.durable(), table.durable()])).toEqual([true, true])
    expect(attempts).toBe(2)
  } finally {
    for (const db of connections) db.close()
  }
})

test('a blocked upgrade yields to a new request when the other tab closes', async () => {
  const { factory, connections } = tracked()
  const tab = await new Promise<IDBDatabase>((resolve, reject) => {
    const request = factory.open(name, 1)
    request.onsuccess = () => resolve(request.result)
    request.onerror = () => reject(request.error)
  })
  try {
    const table = records(() => factory.open(name, 2))
    expect(await table.durable()).toBe(false)
    const retry = table.durable()
    tab.close()
    expect(await retry).toBe(true)
    expect(await table.count()).toBe(0)
    expect(connections).toHaveLength(2)
  } finally {
    for (const db of connections) db.close()
  }
})

test('a blocked request releases a late connection and preserves the retry', async () => {
  const { factory, connections } = tracked()
  let closed = 0
  const blocked = Object.assign(new EventTarget(), {
    result: { close: () => closed++ },
  }) as unknown as IDBOpenDBRequest
  let attempts = 0
  const table = records(() => (++attempts === 1 ? blocked : factory.open(name, 1)))
  try {
    const opening = table.durable()
    blocked.onblocked!.call(blocked, new IDBVersionChangeEvent('blocked'))
    expect(await opening).toBe(false)
    const retry = table.durable()
    blocked.onsuccess!.call(blocked, new Event('success'))
    expect(closed).toBe(1)
    expect(await retry).toBe(true)
    expect(await table.count()).toBe(0)
    expect(attempts).toBe(2)
  } finally {
    for (const db of connections) db.close()
  }
})
