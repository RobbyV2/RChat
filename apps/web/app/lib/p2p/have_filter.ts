import { b64u, fromB64u } from './canonical'

// Event ids are SHA-256 digests. Four disjoint 18-bit slices pick bits independently.
// At 16 bits per head the false-positive probability is at most (1 - exp(-4/16))^4.
const ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_'
const MAX_BYTES = 512

function positions(id: string, bits: Uint8Array, visit: (byte: number, mask: number) => boolean) {
  for (let i = 0; i < 12; i += 3) {
    const word =
      (ALPHABET.indexOf(id[i]) << 12) |
      (ALPHABET.indexOf(id[i + 1]) << 6) |
      ALPHABET.indexOf(id[i + 2])
    const at = word & (bits.length * 8 - 1)
    if (!visit(at >>> 3, 1 << (at & 7))) return false
  }
  return true
}

export function haveFilter(ids: readonly string[]): string {
  const max = MAX_BYTES / 2
  const n = Math.min(ids.length, max)
  const bytes = new Uint8Array(2 ** Math.ceil(Math.log2(Math.max(8, 2 * n))))
  for (const id of ids.slice(0, n))
    positions(id, bytes, (byte, mask) => {
      bytes[byte] |= mask
      return true
    })
  return b64u(bytes)
}

export function readHaveFilter(raw: unknown): ((id: string) => boolean) | null {
  if (typeof raw !== 'string' || raw.length > Math.ceil((MAX_BYTES * 4) / 3)) return null
  try {
    const bytes = fromB64u(raw)
    if (bytes.length < 8 || (bytes.length & (bytes.length - 1)) !== 0) return null
    return id => positions(id, bytes, (byte, mask) => (bytes[byte] & mask) !== 0)
  } catch {
    return null
  }
}
