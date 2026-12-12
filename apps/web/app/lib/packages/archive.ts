import { invalidLine, Refused } from '../refusal'

export interface ArchiveLimits {
  entries: number
  packed: number
  unpacked: number
  maxFile: (name: string) => number | null
}

const refuse = (line = 'Choose a complete package with matching ZIP entries.'): never => {
  throw new Refused(invalidLine('package', line))
}

const crcTable = Uint32Array.from({ length: 256 }, (_, n) => {
  let c = n
  for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (c & 1 ? 0xedb88320 : 0)
  return c
})

export function crc32(bytes: Uint8Array) {
  let crc = -1
  for (const byte of bytes) crc = crcTable[(crc ^ byte) & 255] ^ (crc >>> 8)
  return (crc ^ -1) >>> 0
}

export async function inflateBounded(
  bytes: Uint8Array,
  limit: number,
  format: 'deflate' | 'deflate-raw' = 'deflate-raw'
) {
  const stream = new Blob([bytes.slice()]).stream().pipeThrough(new DecompressionStream(format))
  const reader = stream.getReader()
  const parts: Uint8Array[] = []
  let size = 0
  try {
    for (;;) {
      const { value, done } = await reader.read()
      if (done) break
      size += value.length
      if (size > limit) return refuse('The file expands beyond its size limit.')
      parts.push(value)
    }
  } finally {
    await reader.cancel().catch(() => {})
    reader.releaseLock()
  }
  const out = new Uint8Array(size)
  let at = 0
  for (const part of parts) {
    out.set(part, at)
    at += part.length
  }
  return out
}

interface Entry {
  name: string
  offset: number
  start: number
  end: number
  size: number
  checksum: number
  compressed: boolean
}

const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })

// Single-disk ZIP with known sizes. No data descriptors, alternate path encodings,
// links, hidden entries or overlapping payloads. Nothing is extracted to disk.
function directory(bytes: Uint8Array, limits: ArchiveLimits): Entry[] {
  const end = bytes.length - 22
  if (end < 0) return refuse()
  const data = new DataView(bytes.buffer, bytes.byteOffset, bytes.length)
  const short = (at: number) => data.getUint16(at, true)
  const word = (at: number) => data.getUint32(at, true)
  const count = short(end + 10)
  const index = word(end + 16)
  if (
    word(end) !== 0x06054b50 ||
    word(end + 4) !== 0 ||
    short(end + 20) !== 0 ||
    short(end + 8) !== count ||
    !count ||
    count > limits.entries ||
    index + word(end + 12) !== end
  )
    return refuse()

  const entries: Entry[] = []
  const paths = new Set<string>()
  let at = index
  let total = 0
  for (let i = 0; i < count; i++) {
    if (at + 46 > end || word(at) !== 0x02014b50) return refuse()
    const flags = short(at + 8)
    const method = short(at + 10)
    const checksum = word(at + 16)
    const packed = word(at + 20)
    const size = word(at + 24)
    const n = short(at + 28)
    const kind = short(at + 40) & 0xf000
    const offset = word(at + 42)
    if (
      !n ||
      n > 512 ||
      at + 46 + n > end ||
      (method !== 0 && method !== 8) ||
      (method === 0 && packed !== size) ||
      flags & ~(method === 8 ? 0x806 : 0x800) ||
      word(at + 30) !== 0 ||
      short(at + 34) !== 0 ||
      (kind !== 0 && kind !== 0x8000) ||
      short(at + 38) & 0x10 ||
      offset + 30 + n + packed > index ||
      word(offset) !== 0x04034b50 ||
      short(offset + 28) !== 0
    )
      return refuse()
    for (let j = 0; j < 24; j++) if (bytes[offset + 4 + j] !== bytes[at + 6 + j]) return refuse()
    for (let j = 0; j < n; j++) if (bytes[offset + 30 + j] !== bytes[at + 46 + j]) return refuse()

    const name = decoder.decode(bytes.subarray(at + 46, at + 46 + n))
    const folded = name.toLowerCase()
    if (
      paths.has(folded) ||
      name.split('/').some(piece => !/^[a-zA-Z0-9_.@+-]+$/.test(piece) || piece.endsWith('.'))
    )
      return refuse('A package file has an unsafe or repeated name.')
    paths.add(folded)
    total += size
    const cap = limits.maxFile(name)
    if (cap === null) return refuse('The package has an unexpected file.')
    if (size > cap || total > limits.unpacked) return refuse('The package is too large to unpack.')
    const start = offset + 30 + n
    entries.push({
      name,
      offset,
      start,
      end: start + packed,
      size,
      checksum,
      compressed: method === 8,
    })
    at += 46 + n
  }
  if (at !== end) return refuse()
  entries.sort((a, b) => a.offset - b.offset)
  let next = 0
  for (const entry of entries) {
    if (entry.offset !== next) return refuse()
    next = entry.end
  }
  if (next !== index) return refuse()
  return entries
}

export async function readArchive(input: Uint8Array, limits: ArchiveLimits) {
  if (input.length > limits.packed) return refuse('Choose a smaller package.')
  const files = new Map<string, Uint8Array>()
  const bytes = new Uint8Array(input)
  try {
    const entries = directory(bytes, limits)
    for (const { name, start, end, size, checksum, compressed } of entries) {
      const packed = bytes.subarray(start, end)
      const file = compressed ? await inflateBounded(packed, size) : packed.slice()
      if (file.length !== size || crc32(file) !== checksum) return refuse()
      files.set(name, file)
    }
  } catch (error) {
    if (error instanceof Refused) throw error
    return refuse()
  }
  return files
}
