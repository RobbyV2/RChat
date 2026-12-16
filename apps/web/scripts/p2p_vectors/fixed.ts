// What every vector area shares: fixed keys, a fixed time, a random source that gives the same
// bytes on every run, and the JSON forms of bytes.
import { sha256 } from '@noble/hashes/sha2.js'
import { toHex } from '../../app/lib/bytes'
import { b64u, utf8 } from '../../app/lib/p2p/canonical'
import { signCert, signHcert, upgradeStatement, keyId, publicOf } from '../../app/lib/p2p/keys'
import type { Cert, Hcert, KeyPair } from '../../app/lib/p2p/keys'

export const AT = 1_762_400_000_000

const keys = new Map<string, KeyPair>()

// The key pair of a name.
export const key = (name: string): KeyPair => {
  let k = keys.get(name)
  if (!k) {
    const sk = sha256(utf8(`rchat-p2p-vector ${name}`))
    k = { sk, pk: publicOf(sk) }
    keys.set(name, k)
  }
  return k
}

export const id = (name: string) => keyId(key(name).pk)

// 32 fixed bytes of a name, as an event, room or blob id.
export const digestOf = (name: string) => b64u(sha256(utf8(`rchat-p2p-vector id ${name}`)))

export const bytesOfName = (name: string, len: number) => {
  const out = new Uint8Array(len)
  for (let at = 0, n = 0; at < len; n += 1) {
    const part = sha256(utf8(`rchat-p2p-vector bytes ${name} ${n}`))
    out.set(part.subarray(0, Math.min(32, len - at)), at)
    at += 32
  }
  return out
}

// File bytes that need no storing: byte `i` is a function of `i` and the seed.
export const patternBytes = (seed: number, len: number) => {
  const out = new Uint8Array(len)
  let x = (seed * 2654435761) >>> 0
  for (let i = 0; i < len; i += 1) {
    x = (Math.imul(x, 1664525) + 1013904223) >>> 0
    out[i] = x >>> 24
  }
  return out
}

export const hex = (b: Uint8Array) => toHex(b)

export interface Device {
  ik: KeyPair
  dk: KeyPair
  cert: Cert
  hybrid: { up: Uint8Array; hcert: Hcert }
}

const devices = new Map<string, Device>()

// A device of identity `who`: its keys, its certificate and its hybrid proof.
export const device = (who: string, n = 1): Device => {
  const name = `${who} ${n}`
  let d = devices.get(name)
  if (!d) {
    const ik = key(`ik ${who}`)
    const dk = key(`dk ${who} ${n}`)
    d = {
      ik,
      dk,
      cert: signCert(ik, dk.pk, AT, `Device ${n}`),
      hybrid: { up: upgradeStatement(ik), hcert: signHcert(ik, dk) },
    }
    devices.set(name, d)
  }
  return d
}

// A random source that gives the same bytes on every run: draw `n` (counted from 0) is
// SHA-256("rchat-p2p-vector random " + label + " " + n) for every 32 bytes asked for, cut to the
// length asked. `use` runs code with it in place of the system's; `draws` lists what was drawn.
export class FixedRandom {
  draws: string[] = []
  private n = 0

  constructor(readonly label: string) {}

  fill(out: Uint8Array) {
    for (let at = 0; at < out.length; at += 32) {
      const part = sha256(utf8(`rchat-p2p-vector random ${this.label} ${this.n}`))
      this.n += 1
      out.set(part.subarray(0, Math.min(32, out.length - at)), at)
    }
    this.draws.push(b64u(out))
  }

  // What was drawn since the last call.
  taken() {
    return this.draws.splice(0)
  }

  async use<T>(run: () => T | Promise<T>): Promise<T> {
    const real = crypto.getRandomValues
    const fixed = <A extends ArrayBufferView | null>(array: A): A => {
      if (array) this.fill(new Uint8Array(array.buffer, array.byteOffset, array.byteLength))
      return array
    }
    Object.defineProperty(crypto, 'getRandomValues', { value: fixed, configurable: true })
    try {
      return await run()
    } finally {
      Object.defineProperty(crypto, 'getRandomValues', { value: real, configurable: true })
    }
  }
}

// A value as JSON holds it: what `JSON.stringify` drops is dropped here too.
export const plain = <T>(x: T): T => JSON.parse(JSON.stringify(x)) as T

export const errorOf = (run: () => unknown): string | null => {
  try {
    run()
    return null
  } catch (e) {
    return e instanceof Error ? e.message : String(e)
  }
}

export const errorOfAsync = async (run: () => Promise<unknown>): Promise<string | null> => {
  try {
    await run()
    return null
  } catch (e) {
    return e instanceof Error ? e.message : String(e)
  }
}
