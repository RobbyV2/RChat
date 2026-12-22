// The Rust core owns the version steps. The adapter only translates them to IndexedDB calls.
// Resolve the schema lazily. Importing the login and account views must not load P2P.
import { unwrap, type IDBPTransaction } from 'idb'
import { core, answer } from './core_load'
import type { P2pDatabase, P2pSchema, StoreName } from './db'

// IndexedDB can hold values that JSON cannot represent. Reject one corrupt record at
// a time. Turning a nonfinite channel id into JSON null would retarget a ping to a DM.
export function storedText(row: unknown): string {
  try {
    return (
      JSON.stringify(row, (_key, value: unknown) => {
        if (
          (typeof value === 'number' && !Number.isFinite(value)) ||
          (typeof value === 'string' && !value.isWellFormed())
        )
          throw new Error('Unreadable stored value')
        return value
      }) ?? 'null'
    )
  } catch {
    return 'null'
  }
}

type Step =
  | { create: StoreName; path: string | string[] | null }
  | { table: StoreName; index: string; path: string | string[]; multi: boolean }
  | { put: StoreName; key: string; value: unknown }

type Upgrade = (
  db: P2pDatabase,
  tx: IDBPTransaction<P2pSchema, StoreName[], 'versionchange'>
) => void

let steps: Upgrade[] | undefined
export function upgrades() {
  return (steps ??= answer<Step[][]>(core().storeSchema()).map(version => (db, tx) => {
    const raw = unwrap(db)
    const change = unwrap(tx)
    for (const step of version) {
      // The SQLite-backed bridge treats an explicit null keyPath as the string "null".
      if ('create' in step)
        raw.createObjectStore(step.create, step.path === null ? undefined : { keyPath: step.path })
      else if ('index' in step)
        change
          .objectStore(step.table)
          .createIndex(step.index, step.path, { multiEntry: step.multi })
      else change.objectStore(step.put).put(step.value, step.key)
    }
  }))
}

export const dbVersion = () => upgrades().length

type Write =
  { store: StoreName; put: unknown; key?: IDBValidKey } | { store: StoreName; delete: IDBValidKey }

type Read = { store: StoreName; key: IDBValidKey }

// Read-set / compute / write-set on stored rows. Run the synchronous calculation and queue all
// writes during the last read callback, before a browser can commit an idle transaction. The
// result belongs to the caller only after the transaction commits. Crypto and Blob work happens
// outside this callback, and callers that prepared data check it against the current rows here.
export function atomic<T>(
  db: IDBDatabase,
  stores: StoreName[],
  reads: Read[],
  compute: (values: unknown[]) => { writes: Write[]; result: T }
): Promise<T> {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(stores, 'readwrite')
    const values = new Array<unknown>(reads.length)
    let pending = reads.length
    let result: T
    tx.oncomplete = () => resolve(result)
    tx.onabort = () => reject(tx.error ?? new Error('Storage transaction aborted'))
    const finish = () => {
      try {
        const plan = compute(values)
        for (const change of plan.writes) {
          const store = tx.objectStore(change.store)
          if ('delete' in change) store.delete(change.delete)
          else if (change.key === undefined) store.put(change.put)
          else store.put(change.put, change.key)
        }
        result = plan.result
      } catch (error) {
        tx.abort()
        reject(error)
      }
    }
    if (!pending) return finish()
    for (const [i, read] of reads.entries()) {
      const request = tx.objectStore(read.store).get(read.key)
      request.onsuccess = () => {
        values[i] = request.result
        if (!--pending) finish()
      }
    }
  })
}

// Inline-key records with no sealed fields and the out-of-line entries of meta.
export function updateRecord<S extends 'self' | 'contacts' | 'rooms' | 'blobs' | 'meta' | 'kept'>(
  db: IDBDatabase,
  store: S,
  key: string,
  fn: (current: P2pSchema[S]['value'] | undefined) => P2pSchema[S]['value'] | null
) {
  return atomic(db, [store], [{ store, key }], ([stored]) => {
    const current = stored as P2pSchema[S]['value'] | undefined
    const next = fn(current)
    return {
      writes: next === null ? [] : [{ store, put: next, ...(store === 'meta' ? { key } : {}) }],
      result: next ?? current,
    }
  })
}
