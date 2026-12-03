// The keys one package holds on this device. A package names a key by its handle and never
// sees the secret; the host keeps one store per package and persists what `records` gives.
import type { Decapsulator, Signer } from './load'
import { roles } from './load'
import { decapsulator } from './kem'
import { signer } from './sig'
import type { SuiteId } from './suite'

export type Held =
  | { kind: 'sign'; suite: SuiteId; key: Signer }
  | { kind: 'kem'; suite: SuiteId; key: Decapsulator }
  | { kind: 'secret'; bytes: Uint8Array }

// What the host persists for a key: its seed, or the secret itself.
export interface KeyRecord {
  handle: string
  kind: Held['kind']
  suite: SuiteId | null
  secret: Uint8Array
}

export interface KeyStore {
  // A new signing or decapsulation key from fresh randomness.
  generate(kind: 'sign' | 'kem', suite: SuiteId): { handle: string; publicKey: Uint8Array }
  // Holds a symmetric secret, which is wiped when it is forgotten.
  hold(bytes: Uint8Array): string
  get<K extends Held['kind']>(handle: unknown, kind: K): Extract<Held, { kind: K }> | null
  forget(handle: unknown): boolean
  records(): KeyRecord[]
  size(): number
  readonly max: number
}

const HANDLE_BYTES = 16

const made = (record: KeyRecord): Held | null =>
  record.kind === 'secret'
    ? { kind: 'secret', bytes: record.secret.slice() }
    : record.suite === null
      ? null
      : record.kind === 'sign'
        ? { kind: 'sign', suite: record.suite, key: signer(record.suite, record.secret) }
        : { kind: 'kem', suite: record.suite, key: decapsulator(record.suite, record.secret) }

export const keyStore = (
  stored: readonly KeyRecord[] = [],
  max = 256,
  random: (n: number) => Uint8Array = n => roles().randomBytes(n)
): KeyStore => {
  const held = new Map<string, { record: KeyRecord; key: Held }>()
  for (const record of stored.slice(0, max)) {
    const key = made(record)
    if (key) held.set(record.handle, { record: { ...record, secret: record.secret.slice() }, key })
  }
  const fresh = () =>
    `k_${Array.from(random(HANDLE_BYTES), b => b.toString(16).padStart(2, '0')).join('')}`
  const put = (record: KeyRecord, key: Held) => {
    if (held.size >= max) throw new Error('The key store is full')
    held.set(record.handle, { record, key })
    return record.handle
  }
  return {
    generate(kind, suite) {
      const record: KeyRecord = { handle: fresh(), kind, suite, secret: random(32) }
      const key = made(record)
      if (!key || key.kind === 'secret') throw new Error('unsupported')
      put(record, key)
      return { handle: record.handle, publicKey: key.key.publicKey() }
    },
    hold(bytes) {
      const record: KeyRecord = {
        handle: fresh(),
        kind: 'secret',
        suite: null,
        secret: bytes.slice(),
      }
      return put(record, { kind: 'secret', bytes: record.secret })
    },
    get(handle, kind) {
      const found = typeof handle === 'string' ? held.get(handle)?.key : undefined
      return found?.kind === kind ? (found as Extract<Held, { kind: typeof kind }>) : null
    },
    forget(handle) {
      const found = typeof handle === 'string' ? held.get(handle) : undefined
      if (!found || typeof handle !== 'string') return false
      held.delete(handle)
      found.record.secret.fill(0)
      if (found.key.kind === 'secret') found.key.bytes.fill(0)
      else found.key.key.free()
      return true
    },
    records: () =>
      Array.from(held.values(), ({ record }) => ({ ...record, secret: record.secret.slice() })),
    size: () => held.size,
    max,
  }
}
