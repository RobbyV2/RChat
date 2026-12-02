// The byte encodings every signed, sealed, hashed or derived input is built from.

const encoder = new TextEncoder()

export const utf8 = (s: string) => encoder.encode(s)

export const cat = (...parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0))
  let at = 0
  for (const p of parts) {
    out.set(p, at)
    at += p.length
  }
  return out
}

const sized = (n: number | bigint, bytes: number) => {
  let rest = BigInt(n)
  if (rest < 0n || rest >= 1n << BigInt(bytes * 8)) throw new RangeError('Number out of range')
  const out = new Uint8Array(bytes)
  for (let i = bytes - 1; i >= 0; i--) {
    out[i] = Number(rest & 0xffn)
    rest >>= 8n
  }
  return out
}

// Big-endian integers.
export const u8 = (n: number) => sized(n, 1)
export const u16 = (n: number) => sized(n, 2)
export const u32 = (n: number) => sized(n, 4)
export const u64 = (n: number | bigint) => sized(n, 8)

// `b` behind its length as two big-endian bytes. Text is written as UTF-8.
export const lp = (b: Uint8Array | string) => {
  const bytes = typeof b === 'string' ? utf8(b) : b
  if (bytes.length > 0xffff) throw new RangeError('Field too long')
  return cat(u16(bytes.length), bytes)
}

const B64U = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_'

// Base64url without padding.
export const b64u = (b: Uint8Array) => {
  let out = ''
  for (let i = 0; i < b.length; i += 3) {
    const n = (b[i] << 16) | ((b[i + 1] ?? 0) << 8) | (b[i + 2] ?? 0)
    out += B64U[n >> 18] + B64U[(n >> 12) & 63]
    if (i + 1 < b.length) out += B64U[(n >> 6) & 63]
    if (i + 2 < b.length) out += B64U[n & 63]
  }
  return out
}

// The bytes of canonical base64url without padding; null for anything else.
export const unb64u = (s: string): Uint8Array | null => {
  if (!/^[A-Za-z0-9_-]*$/.test(s) || s.length % 4 === 1) return null
  const out = new Uint8Array(Math.floor((s.length * 3) / 4))
  let at = 0
  for (let i = 0; i < s.length; i += 4) {
    const part = s.slice(i, i + 4)
    let n = 0
    for (let k = 0; k < 4; k++) n = (n << 6) | (k < part.length ? B64U.indexOf(part[k]) : 0)
    out[at++] = n >> 16
    if (part.length > 2) out[at++] = (n >> 8) & 255
    if (part.length > 3) out[at++] = n & 255
  }
  return b64u(out) === s ? out : null
}

// Lowercase hex.
export const hex = (b: Uint8Array) => {
  let out = ''
  for (const x of b) out += x.toString(16).padStart(2, '0')
  return out
}

// The bytes of lowercase hex; null for anything else.
export const unhex = (s: string): Uint8Array | null => {
  if (!/^([0-9a-f]{2})*$/.test(s)) return null
  const out = new Uint8Array(s.length / 2)
  for (let i = 0; i < out.length; i++) out[i] = parseInt(s.slice(i * 2, i * 2 + 2), 16)
  return out
}

// A byte string behind its variable-size length.
export const opaque = (b: Uint8Array) => {
  const n = b.length
  if (n < 0x40) return cat(u8(n), b)
  if (n < 0x4000) return cat(new Uint8Array([0x40 | (n >> 8), n & 255]), b)
  if (n >= 0x40000000) throw new RangeError('Field too long')
  return cat(u32(0x80000000 + n), b)
}

// The byte string that starts at `at` behind its variable-size length, and where it ends; null
// when the bytes run out or the length is not written in as few bytes as hold it.
export const readOpaque = (
  b: Uint8Array,
  at: number
): { bytes: Uint8Array; end: number } | null => {
  if (at >= b.length) return null
  const more = b[at] >> 6
  if (more === 3) return null
  const width = more === 2 ? 4 : more + 1
  if (at + width > b.length) return null
  let n = b[at] & 63
  for (let i = 1; i < width; i++) n = n * 256 + b[at + i]
  if ((more === 1 && n < 0x40) || (more === 2 && n < 0x4000)) return null
  const end = at + width + n
  return end > b.length ? null : { bytes: b.subarray(at + width, end), end }
}
