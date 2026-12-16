// What the encryption module's device runs on in the browser: the account's IndexedDB storage,
// the local keys its secrets are sealed with, the page that makes its requests, and the clock.
// Values cross as JSON text with bytes as {"$bytes": "<base64url>"}; the stored records keep
// their byte arrays.
import { anything, bool, int, obj, opt, parseJson, str } from '../schema'
import { b64u, unb64u } from './bytes'
import { localKeys, sharedLocalKey, type E2eeDb, type LocalKeys } from './storage'

const STRICT = { durability: 'strict' } as const

// JSON text the device sent; it is the module's own, so a value that doesn't read is a fault.
export const readJson = (text: string): unknown => {
  const out = parseJson(text, anything)
  if (!out.ok) throw new Error('Invalid encryption answer')
  return out.value
}
const MAX = Number.MAX_SAFE_INTEGER

// A value as JSON holds it: byte arrays tagged.
export const tag = (x: unknown): unknown => {
  if (x instanceof Uint8Array) return { $bytes: b64u(x) }
  if (Array.isArray(x)) return x.map(tag)
  if (x && typeof x === 'object')
    return Object.fromEntries(Object.entries(x).map(([k, v]) => [k, tag(v)]))
  return x
}

// A value as the browser holds it: tagged bytes back to byte arrays.
export const untag = (x: unknown): unknown => {
  if (Array.isArray(x)) return x.map(untag)
  if (x && typeof x === 'object') {
    const o = x as Record<string, unknown>
    const keys = Object.keys(o)
    if (keys.length === 1 && typeof o.$bytes === 'string')
      return unb64u(o.$bytes) ?? new Uint8Array()
    return Object.fromEntries(keys.map(k => [k, untag(o[k])]))
  }
  return x
}

type Key = string | (string | number)[]

// The keys of a store that start with `prefix`, its array key filled out to its key path.
const rangeOf = (db: E2eeDb, store: string, prefix: string): IDBKeyRange | undefined => {
  if (!prefix) return undefined
  const parts = readJson(prefix) as (string | number)[]
  const path = db.transaction(store).store.keyPath
  const width = Array.isArray(path) ? path.length : 1
  const fill = (n: number) => Array.from({ length: width - parts.length }, () => n)
  return IDBKeyRange.bound([...parts, ...fill(0)], [...parts, ...fill(MAX)])
}

interface Change {
  op: 'put' | 'delete' | 'deletePrefix' | 'clear'
  store: string
  key?: Key | null
  value?: unknown
  prefix?: (string | number)[]
}

// The device's storage, over the database `open` gives; `wipe` deletes it and opens it again.
export const hostStore = (
  first: E2eeDb,
  again: () => Promise<E2eeDb>,
  wipe: () => Promise<void>
) => {
  let db = first
  return {
    get db() {
      return db
    },
    async get(store: string, key: string) {
      const found: unknown = await db.get(store, readJson(key) as Key)
      return found === undefined ? undefined : JSON.stringify(tag(found))
    },
    async all(store: string, prefix: string) {
      const rows: unknown[] = await db.getAll(store, rangeOf(db, store, prefix))
      return JSON.stringify(rows.map(tag))
    },
    async keys(store: string, prefix: string) {
      return JSON.stringify(await db.getAllKeys(store, rangeOf(db, store, prefix)))
    },
    async write(changes: string) {
      const list = readJson(changes) as Change[]
      if (!list.length) return
      const stores = [...new Set(list.map(c => c.store))]
      const t = db.transaction(stores, 'readwrite', STRICT)
      for (const c of list) {
        const s = t.objectStore(c.store)
        if (c.op === 'put') {
          const value = untag(c.value)
          await (c.key === null || c.key === undefined ? s.put(value) : s.put(value, c.key))
        } else if (c.op === 'delete' && c.key !== undefined && c.key !== null) await s.delete(c.key)
        else if (c.op === 'deletePrefix' && c.prefix) {
          const range = rangeOf(db, c.store, JSON.stringify(c.prefix))
          if (range) await s.delete(range)
        } else if (c.op === 'clear') await s.clear()
      }
      await t.done
    },
    async wipe() {
      db.close()
      await wipe()
      db = await again()
    },
  }
}

// The local keys a device's secrets are sealed with: this profile's own (0), and a shared
// computer's (1 and on), made with the share its session holds. They never leave WebCrypto.
export const hostVault = (store: { db: E2eeDb }, make?: () => Promise<LocalKeys>) => {
  let keys: LocalKeys | null = null
  const shared: CryptoKey[] = []
  const keyOf = (n: number) => {
    const key = n === 0 ? keys?.wrap : shared[n - 1]
    if (!key) throw new Error('This shared device needs its session to open')
    return key
  }
  const buf = (b: Uint8Array) => b.slice().buffer
  return {
    async ready() {
      keys = await localKeys(store.db, make)
    },
    async shared(share: Uint8Array) {
      if (!keys) keys = await localKeys(store.db, make)
      shared.push(await sharedLocalKey(keys.hmac, share))
      return shared.length
    },
    async seal(n: number, iv: Uint8Array, aad: Uint8Array, plain: Uint8Array) {
      return new Uint8Array(
        await crypto.subtle.encrypt(
          { name: 'AES-GCM', iv: buf(iv), additionalData: buf(aad) },
          keyOf(n),
          buf(plain)
        )
      )
    },
    async open(n: number, aad: Uint8Array, iv: Uint8Array, ct: Uint8Array) {
      try {
        return new Uint8Array(
          await crypto.subtle.decrypt(
            { name: 'AES-GCM', iv: buf(iv), additionalData: buf(aad) },
            keyOf(n),
            buf(ct)
          )
        )
      } catch {
        return null
      }
    },
  }
}

// The page as the device reaches it: the instance's routes through the page's request client,
// whose refusals keep their `status`, and where the device's news goes.
export interface PageLink {
  ask(route: string, args: unknown[]): Promise<unknown>
  emit(event: unknown): void
}

const TOLD = obj({
  id: int(),
  ok: bool,
  value: opt(anything),
  error: opt(str()),
  status: opt(int()),
  data: opt(anything),
})

// The worker's end of the page link: requests go to the page with `post`; `told` takes the
// page's answer `{told}` and says whether it was one.
export const pageLink = (post: (m: unknown) => void) => {
  let next = 0
  const waiting = new Map<number, { ok: (v: unknown) => void; fail: (e: Error) => void }>()
  return {
    ask: (route: string, args: unknown[]) =>
      new Promise<unknown>((ok, fail) => {
        next += 1
        waiting.set(next, { ok, fail })
        post({ e2ee: { ask: { id: next, route, args } } })
      }),
    emit: (event: unknown) => post({ e2ee: { event } }),
    told(m: unknown): boolean {
      const told = (m as { told?: unknown } | null)?.told
      if (told === undefined) return false
      const t = TOLD.parse(told)
      if (!t.ok) return true
      const w = waiting.get(t.value.id)
      if (!w) return true
      waiting.delete(t.value.id)
      const { ok, value, error, status, data } = t.value
      if (ok) w.ok(value ?? null)
      else w.fail(Object.assign(new Error(error ?? 'Request failed'), { status, data }))
      return true
    },
  }
}

export const noPage: PageLink = {
  ask: async route => {
    throw new Error(`No route ${route} here`)
  },
  emit: () => {},
}

export const hostNet = (page: PageLink) => ({
  call: async (route: string, args: string) => {
    const list = untag(readJson(args))
    const out = await page.ask(route, Array.isArray(list) ? list : [])
    return JSON.stringify(tag(out ?? null))
  },
  emit: (event: string) => page.emit(untag(readJson(event))),
})

export const hostClock = (now: () => number, wait: (ms: number) => Promise<void>) => ({
  nowMs: now,
  deviceMs: now,
  wait,
})
