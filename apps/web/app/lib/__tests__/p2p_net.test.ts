import { expect, test } from 'bun:test'
import { deleteDB, openDB } from 'idb'
import { setImmediate as nextTask } from 'node:timers/promises'
import { flush } from './helpers/test_clock'
import { settle } from './p2p_net'

test('settling a peer waits for a timer, a digest and the resulting database write', async () => {
  const name = 'peer-settle'
  const db = await openDB(name, 1, { upgrade: db => db.createObjectStore('messages') })
  let written = false
  const work = (async () => {
    await nextTask()
    await flush()
    const digest = await crypto.subtle.digest('SHA-256', new Uint8Array([1]))
    await db.put('messages', digest, 'first')
    written = true
  })()
  try {
    await settle()
    expect(written).toBe(true)
    expect((await db.get('messages', 'first')).byteLength).toBe(32)
  } finally {
    await work
    db.close()
    await deleteDB(name)
  }
})
