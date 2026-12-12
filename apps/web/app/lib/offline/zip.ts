import { entryKey } from './export_names'

const MAX_ENTRIES = 200_000
const MAX_INDEX = 32 * 1024 * 1024
const MAX_NAME_BYTES = 2048

const CRC_TABLE = (() => {
  const t = new Uint32Array(256)
  for (let n = 0; n < 256; n += 1) {
    let c = n
    for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
    t[n] = c >>> 0
  }
  return t
})()

export const crc32 = (data: Uint8Array, prev = 0) => {
  let c = (prev ^ 0xffffffff) >>> 0
  for (let i = 0; i < data.length; i += 1) c = CRC_TABLE[(c ^ data[i]) & 0xff] ^ (c >>> 8)
  return (c ^ 0xffffffff) >>> 0
}

const MAX32 = 0xffffffff
const MAX16 = 0xffff

class Bytes {
  private parts: number[] = []
  u8(v: number) {
    this.parts.push(v & 0xff)
    return this
  }
  u16(v: number) {
    return this.u8(v).u8(v >>> 8)
  }
  u32(v: number) {
    return this.u16(v & 0xffff).u16(Math.floor(v / 0x10000) & 0xffff)
  }
  u64(v: number) {
    return this.u32(v % 0x100000000).u32(Math.floor(v / 0x100000000))
  }
  raw(b: Uint8Array) {
    for (const x of b) this.parts.push(x)
    return this
  }
  get length() {
    return this.parts.length
  }
  done() {
    return Uint8Array.from(this.parts)
  }
}

// DOS time and date of a JS time (local fields, as zip tools expect).
const dos = (ms: number) => {
  const d = new Date(ms)
  const time = (d.getHours() << 11) | (d.getMinutes() << 5) | Math.floor(d.getSeconds() / 2)
  const date = (Math.max(0, d.getFullYear() - 1980) << 9) | ((d.getMonth() + 1) << 5) | d.getDate()
  return { time, date }
}

interface Written {
  name: Uint8Array
  offset: number
  size: number
  crc: number
  time: number
  date: number
}

export interface ZipOptions {
  zip64?: boolean
  now: number
}

// Writes entries one after another to `out`. `add` takes the entry's bytes as an async iterable
// of chunks.
export class ZipWriter {
  private offset = 0
  private state: 'open' | 'writing' | 'ended' = 'open'
  private indexBytes = 0
  private entries: Written[] = []
  private names = new Set<string>()
  constructor(
    private out: (chunk: Uint8Array) => Promise<void> | void,
    private opts: ZipOptions
  ) {}

  private async emit(b: Uint8Array) {
    this.offset += b.length
    if (!Number.isSafeInteger(this.offset)) throw new Error('Archive too large')
    await this.out(b)
  }

  async add(name: string, data: AsyncIterable<Uint8Array> | Iterable<Uint8Array>) {
    if (this.state !== 'open') throw new Error('Archive is not writable')
    this.state = 'writing'
    const key = entryKey(name)
    if (this.names.has(key)) throw new Error('Duplicate archive entry')
    this.names.add(key)
    const enc = new TextEncoder().encode(name)
    this.indexBytes += enc.length + 74
    if (enc.length > MAX_NAME_BYTES || this.indexBytes > MAX_INDEX || this.names.size > MAX_ENTRIES)
      throw new Error('Too many archive entries')
    const { time, date } = dos(this.opts.now)
    const offset = this.offset
    const z64 = this.opts.zip64 === true || offset >= MAX32
    // Local header: sizes and CRC are zero here and follow in the data descriptor (bit 3).
    const lh = new Bytes()
      .u32(0x04034b50)
      .u16(45)
      .u16(0x0808)
      .u16(0)
      .u16(time)
      .u16(date)
      .u32(0)
      .u32(z64 ? MAX32 : 0)
      .u32(z64 ? MAX32 : 0)
      .u16(enc.length)
      .u16(z64 ? 20 : 0)
      .raw(enc)
    if (z64) lh.u16(0x0001).u16(16).u64(0).u64(0)
    await this.emit(lh.done())
    let size = 0
    let crc = 0
    for await (const chunk of data) {
      crc = crc32(chunk, crc)
      size += chunk.length
      if (!z64 && size >= MAX32) throw new Error('Use ZIP64 for large entries')
      await this.emit(chunk)
    }
    const big = z64 || size >= MAX32 || offset >= MAX32
    const dd = new Bytes().u32(0x08074b50).u32(crc)
    if (big) dd.u64(size).u64(size)
    else dd.u32(size).u32(size)
    await this.emit(dd.done())
    this.entries.push({ name: enc, offset, size, crc, time, date })
    this.state = 'open'
  }

  async finish() {
    if (this.state !== 'open') throw new Error('Archive is not writable')
    this.state = 'ended'
    const start = this.offset
    const z64all = this.opts.zip64 === true
    for (const e of this.entries) {
      const big = z64all || e.size >= MAX32 || e.offset >= MAX32
      const extra = new Bytes()
      if (big) extra.u16(0x0001).u16(24).u64(e.size).u64(e.size).u64(e.offset)
      const ex = extra.done()
      const cd = new Bytes()
        .u32(0x02014b50)
        .u16(45)
        .u16(45)
        .u16(0x0808)
        .u16(0)
        .u16(e.time)
        .u16(e.date)
        .u32(e.crc)
        .u32(big ? MAX32 : e.size)
        .u32(big ? MAX32 : e.size)
        .u16(e.name.length)
        .u16(ex.length)
        .u16(0)
        .u16(0)
        .u16(0)
        .u32(0)
        .u32(big ? MAX32 : e.offset)
        .raw(e.name)
        .raw(ex)
      await this.emit(cd.done())
    }
    const cdSize = this.offset - start
    const n = this.entries.length
    const need64 = z64all || n >= MAX16 || cdSize >= MAX32 || start >= MAX32
    if (need64) {
      const eocd64At = this.offset
      await this.emit(
        new Bytes()
          .u32(0x06064b50)
          .u64(44)
          .u16(45)
          .u16(45)
          .u32(0)
          .u32(0)
          .u64(n)
          .u64(n)
          .u64(cdSize)
          .u64(start)
          .done()
      )
      await this.emit(new Bytes().u32(0x07064b50).u32(0).u64(eocd64At).u32(1).done())
    }
    await this.emit(
      new Bytes()
        .u32(0x06054b50)
        .u16(0)
        .u16(0)
        .u16(need64 ? MAX16 : n)
        .u16(need64 ? MAX16 : n)
        .u32(need64 ? MAX32 : cdSize)
        .u32(need64 ? MAX32 : start)
        .u16(0)
        .done()
    )
    return this.offset
  }
}

export interface Entry {
  name: string
  size: number
  crc: number
  data: number
}

export type ReadAt = (start: number, end: number) => Promise<Uint8Array>
export const blobReader =
  (file: Blob): ReadAt =>
  async (start, end) =>
    new Uint8Array(await file.slice(start, end).arrayBuffer())

function valid(ok: boolean): asserts ok {
  if (!ok) throw new Error('Invalid archive')
}

const u64 = (view: DataView, at: number) => {
  const n = Number(view.getBigUint64(at, true))
  valid(Number.isSafeInteger(n))
  return n
}

const exact = async (read: ReadAt, start: number, length: number, limit: number) => {
  valid(start >= 0 && length >= 0 && start <= limit - length)
  const bytes = await read(start, start + length)
  valid(bytes.byteLength === length)
  return new DataView(bytes.buffer, bytes.byteOffset, length)
}

const field = (data: DataView, start: number, n: number) =>
  new Uint8Array(data.buffer, data.byteOffset + start, n)

// Only the stored, single-disk format written above. Check the directory before trusting
// offsets, and the local name, descriptor and boundaries before returning any entries.
export async function readZip(read: ReadAt, size: number): Promise<Entry[]> {
  valid(Number.isSafeInteger(size) && size >= 22)
  let end = size - 22
  const tail = await exact(read, end, 22, size)
  valid(tail.getUint32(0, true) === 0x06054b50 && !tail.getUint32(4, true))
  valid(tail.getUint16(20, true) === 0)
  let count = tail.getUint16(10, true)
  valid(tail.getUint16(8, true) === count)
  let bytes = tail.getUint32(12, true)
  let start = tail.getUint32(16, true)
  if (count === MAX16 || bytes === MAX32 || start === MAX32) {
    const locator = await exact(read, end - 20, 20, end)
    valid(locator.getUint32(0, true) === 0x07064b50 && !locator.getUint32(4, true))
    valid(locator.getUint32(16, true) === 1 && u64(locator, 8) === end - 76)
    end -= 76
    const rec = await exact(read, end, 56, size)
    valid(rec.getUint32(0, true) === 0x06064b50 && u64(rec, 4) === 44)
    valid(!rec.getUint32(16, true) && !rec.getUint32(20, true))
    count = u64(rec, 32)
    valid(u64(rec, 24) === count)
    bytes = u64(rec, 40)
    start = u64(rec, 48)
  }
  valid(count <= MAX_ENTRIES && bytes <= MAX_INDEX && bytes >= count * 46 && start === end - bytes)
  const directory = await exact(read, start, bytes, end)
  const names = new Set<string>()
  const out: Entry[] = []
  const utf8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })
  let pos = 0
  let expected = 0
  for (let i = 0; i < count; i++) {
    valid(pos + 46 <= bytes && directory.getUint32(pos, true) === 0x02014b50)
    valid(directory.getUint32(pos + 8, true) === 0x0808)
    const crc = directory.getUint32(pos + 16, true)
    let length = directory.getUint32(pos + 24, true)
    valid(directory.getUint32(pos + 20, true) === length)
    const n = directory.getUint16(pos + 28, true)
    const extra = directory.getUint16(pos + 30, true)
    valid(!directory.getUint32(pos + 32, true) && !directory.getUint32(pos + 38, true))
    let offset = directory.getUint32(pos + 42, true)
    const big = length === MAX32
    valid(n > 0 && n <= MAX_NAME_BYTES && extra === (big ? 28 : 0))
    pos += 46
    valid(pos + n + extra <= bytes)
    const name = utf8.decode(field(directory, pos, n))
    const key = entryKey(name)
    valid(!names.has(key))
    names.add(key)
    pos += n
    if (big) {
      valid(offset === MAX32 && directory.getUint32(pos, true) === 0x00180001)
      length = u64(directory, pos + 4)
      valid(length === u64(directory, pos + 12))
      offset = u64(directory, pos + 20)
    }
    pos += extra
    valid(offset === expected)
    const local = await exact(read, offset, 30 + n + (big ? 20 : 0), start)
    valid(local.getUint32(0, true) === 0x04034b50 && local.getUint32(6, true) === 0x0808)
    valid(!local.getUint32(14, true) && local.getUint32(18, true) === (big ? MAX32 : 0))
    valid(local.getUint32(22, true) === (big ? MAX32 : 0) && local.getUint16(26, true) === n)
    valid(local.getUint16(28, true) === (big ? 20 : 0) && utf8.decode(field(local, 30, n)) === name)
    if (big) {
      valid(local.getUint32(30 + n, true) === 0x00100001)
      valid(!u64(local, 34 + n) && !u64(local, 42 + n))
    }
    const data = offset + local.byteLength
    valid(length <= start - data)
    const desc = await exact(read, data + length, big ? 24 : 16, start)
    valid(desc.getUint32(0, true) === 0x08074b50 && desc.getUint32(4, true) === crc)
    valid(
      big
        ? u64(desc, 8) === length && u64(desc, 16) === length
        : desc.getUint32(8, true) === length && desc.getUint32(12, true) === length
    )
    expected = data + length + desc.byteLength
    out.push({ name, size: length, crc, data })
  }
  valid(pos === bytes && expected === start)
  return out
}

// A consumer must exhaust the entry before committing it.
export async function* entryChunks(read: ReadAt, e: Entry, piece = 1 << 20) {
  valid(Number.isSafeInteger(piece) && piece > 0 && piece <= 4 << 20)
  let crc = 0
  for (let at = 0; at < e.size; at += piece) {
    const n = Math.min(piece, e.size - at)
    const b = await read(e.data + at, e.data + at + n)
    valid(b.length === n)
    crc = crc32(b, crc)
    yield b
  }
  if (crc !== e.crc) throw new Error('Archive checksum failed')
}
