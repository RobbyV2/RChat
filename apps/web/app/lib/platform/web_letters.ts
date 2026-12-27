import { deleteDB, openDB, type DBSchema } from 'idb'
import { checkedCopy, matchingMessages, type LetterCopy } from '../offline/letter_copy'
import type { OfflineOwner } from './offline_store'
import { offlineName } from './web_offline_store'

interface Library extends DBSchema {
  copies: { key: string; value: LetterCopy }
}

const name = (owner: OfflineOwner) => offlineName(owner) + ':letters'
export const eraseLetters = (owner: OfflineOwner) => deleteDB(name(owner))

export async function openLetters(owner: OfflineOwner) {
  const { signal } = owner
  signal.throwIfAborted()
  let closed = false
  function close() {
    closed = true
    signal.removeEventListener('abort', close)
    db.close()
  }
  const db = await openDB<Library>(name(owner), 1, {
    upgrade(d) {
      d.createObjectStore('copies')
    },
    blocking: close,
    terminated: close,
  })
  if (signal.aborted) close()
  else signal.addEventListener('abort', close, { once: true })
  function check() {
    signal.throwIfAborted()
    if (closed) throw new Error('Offline Letters are closed.')
  }
  check()
  async function get(cid: string) {
    check()
    const row = await db.get('copies', cid)
    check()
    return row === undefined ? null : checkedCopy(row, cid)
  }
  async function put(cid: string, row: LetterCopy | null, replaceOnly = false) {
    check()
    const value = row && checkedCopy(row, cid)
    const tx = db.transaction('copies', 'readwrite')
    tx.done.catch(() => {})
    const abort = () => {
      try {
        tx.abort()
      } catch {
        /* already finished */
      }
    }
    signal.addEventListener('abort', abort, { once: true })
    try {
      if (!replaceOnly || (await tx.store.count(cid))) {
        check()
        if (value) await tx.store.put(value, cid)
        else await tx.store.delete(cid)
      }
      await tx.done
      check()
    } catch (error) {
      abort()
      await tx.done.catch(() => {})
      throw error
    } finally {
      signal.removeEventListener('abort', abort)
    }
  }
  return {
    close,
    get,
    put,
    async list(query: string) {
      check()
      const all = []
      const tx = db.transaction('copies')
      let cursor = await tx.store.openCursor()
      while (cursor) {
        check()
        const row = checkedCopy(cursor.value, cursor.key)
        const latest = row.messages.at(-1)!
        if (matchingMessages(row, query).length) {
          all.push({
            cid: row.cid,
            saved: row.saved,
            count: row.messages.length,
            subject: latest.subject,
            author: latest.author,
            bytes: new TextEncoder().encode(JSON.stringify(row)).length,
          })
        }
        cursor = await cursor.continue()
      }
      await tx.done
      check()
      return all.sort((a, b) => b.saved - a.saved)
    },
  }
}
