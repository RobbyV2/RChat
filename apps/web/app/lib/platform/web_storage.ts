import { memoryRecords, memoryTable } from './memory_records'
import type { RecordStore, RecordTable, Stored } from './records'

interface Database {
  request: () => IDBOpenDBRequest
  upgrade: (db: IDBDatabase) => void
  unavailable?: string
}

export const openDatabase = ({ request, upgrade, unavailable }: Database, closed: () => void) =>
  new Promise<IDBDatabase>((resolve, reject) => {
    const req = request()
    // A blocked open can still complete after its caller has given up.
    let blocked = false
    req.onblocked = () => {
      blocked = true
      reject(new Error(unavailable ?? 'IndexedDB blocked'))
    }
    req.onupgradeneeded = () => {
      if (blocked) req.transaction?.abort()
      else upgrade(req.result)
    }
    req.onerror = () =>
      reject(unavailable ? new Error(unavailable) : (req.error ?? new Error('IndexedDB failed')))
    req.onsuccess = () => {
      const db = req.result
      if (blocked) return db.close()
      db.onclose = closed
      db.onversionchange = () => {
        db.close()
        closed()
      }
      resolve(db)
    }
  })

export function sharedDatabase(spec: Database) {
  let pending: Promise<IDBDatabase> | undefined
  return () => {
    if (pending) return pending
    const reset = () => {
      if (pending === opening) pending = undefined
    }
    const opening = openDatabase(spec, reset)
    pending = opening
    void opening.catch(reset)
    return opening
  }
}

// The same static export runs as a hosted instance, a private CLI page or a
// standalone client. Only the HTML supplied by the embedding server selects it.
function marked(name: string) {
  return (
    typeof document !== 'undefined' &&
    !!document.head?.querySelector?.(`meta[name="${name}"][content="1"]`)
  )
}

// Hydration may reconcile the head after the first render. Reuse the
// original decision throughout this document's lifetime.
const modes = new WeakMap<Document, { cli: boolean; hosted: boolean }>()
function mode() {
  if (typeof document === 'undefined') return
  let current = modes.get(document)
  if (!current) {
    current = { cli: marked('rchat-cli-web'), hosted: marked('rchat-hosted') }
    modes.set(document, current)
  }
  return current
}
export const cliWeb = () => mode()?.cli === true
export const hostedPage = () => mode()?.hosted === true

// Installed before the app's scripts by the CLI. Only encrypted table
// snapshots can reach the private profile's one database.
interface PageRecords {
  database(): IDBOpenDBRequest
  id(name: string): string
  seal(name: string, rows: Map<string, Stored>): Uint8Array
  open(name: string, bytes: Uint8Array): Map<string, Stored>
}

export const cliRecords = () =>
  cliWeb() && typeof window !== 'undefined'
    ? (window as Window & { __RCHAT_CLI_RECORDS__?: PageRecords }).__RCHAT_CLI_RECORDS__
    : undefined

// Each bounded table is one sealed value. Keep the read, synchronous edit
// and write in a single transaction, including the table size checks.
export function privateRecords(page: PageRecords): RecordStore {
  const other = memoryRecords()
  const store = 'tables'
  const database = sharedDatabase({
    request: () => page.database(),
    upgrade: db => db.createObjectStore(store),
    unavailable: 'Private records unavailable',
  })
  function open<T extends Stored>(name: string): RecordTable<T> {
    // Binary GIFs cannot be serialized as JSON. Never silently turn one
    // into an empty object or send it through a plaintext fallback.
    if (!name.startsWith('rchat_cmdlog:') && !name.startsWith('rchat_reminders:'))
      return other.open<T>(name)
    const key = page.id(name)
    const transact = async <R>(write: boolean, work: (table: RecordTable<T>) => Promise<R>) => {
      const db = await database()
      return new Promise<R>((resolve, reject) => {
        const tx = db.transaction(store, 'readwrite')
        const table = tx.objectStore(store)
        const read = table.get(key)
        let result: R
        tx.oncomplete = () => resolve(result)
        tx.onabort = () => reject(tx.error ?? new Error('Private records unavailable'))
        read.onsuccess = () => {
          let rows = new Map<string, Stored>()
          if (read.result !== undefined) {
            try {
              if (!(read.result instanceof Uint8Array)) throw new Error('Invalid record')
              rows = page.open(name, read.result)
            } catch {
              table.delete(key)
            }
          }
          work(memoryTable<T>(rows))
            .then(value => {
              result = value
              if (write) {
                if (rows.size) table.put(page.seal(name, rows), key)
                else table.delete(key)
              }
            })
            .catch(error => {
              reject(error)
              tx.abort()
            })
        }
      })
    }
    return {
      put: rows => transact(true, t => t.put(rows)),
      replace: row => transact(true, t => t.replace(row)),
      revise: (limit, change) => transact(true, t => t.revise(limit, change)),
      list: options => transact(false, t => t.list(options)),
      delete: ids => transact(true, t => t.delete(ids)),
      prune: options => transact(true, t => t.prune(options)),
      clear: () => transact(true, t => t.clear()),
      count: () => transact(false, t => t.count()),
      durable: () =>
        database().then(
          () => true,
          () => false
        ),
    }
  }
  return { open, remove: name => open(name).clear() }
}
