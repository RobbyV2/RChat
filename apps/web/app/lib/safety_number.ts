// Safety numbers: 30 digits per identity from 5,200 rounds of SHA-512 over the key, and a pair's
// number as both halves in an order both sides agree on, 60 digits in 12 groups of 5. P2P
// contacts and accounts' encryption keys differ only in the seed and the order.
import { sha512 } from '@noble/hashes/sha2.js'

const ROUNDS = 5200
const GROUPS = 6

const join = (a: Uint8Array, b: Uint8Array) => {
  const out = new Uint8Array(a.length + b.length)
  out.set(a)
  out.set(b, a.length)
  return out
}

// `h = seed`, then 5,200 rounds of `h = SHA-512(h || key)`; six big-endian 40-bit numbers of
// `h` modulo 100,000, zero-padded.
export const fingerprint = (seed: Uint8Array, key: Uint8Array) => {
  let h = seed
  for (let i = 0; i < ROUNDS; i += 1) h = sha512(join(h, key))
  let digits = ''
  for (let c = 0; c < GROUPS; c += 1) {
    let n = 0
    for (let j = 0; j < 5; j += 1) n = n * 256 + h[c * 5 + j]
    digits += String(n % 100000).padStart(5, '0')
  }
  return digits
}

export const groupsOf = (digits: string): string[] => Array.from(digits.match(/.{5}/g) ?? [])
