// A live WebM often has no Duration. Derive it from the Opus packets so
// the preview can seek and a post can be timed, even for a short recording.
type Bytes = Uint8Array<ArrayBuffer>
type Element = { id: number; sizeAt: number; start: number; end: number; open: boolean }

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error('Invalid Opus recording')
}

function number(bytes: Bytes, at: number, end: number, mask = 255) {
  check(at < end && end <= bytes.length && end - at <= 8)
  let n = bytes[at] & mask
  while (++at < end) n = n * 256 + bytes[at]
  check(Number.isSafeInteger(n))
  return n
}

const width = (first: number) => Math.clz32(first) - 23
const SIGNATURE = 0x1a45dfa3
const SEGMENT = 0x18538067
const INFO = 0x1549a966
const TRACKS = 0x1654ae6b
const CLUSTER = 0x1f43b675
const CUES = 0x1c53bb6b
const SEEK = 0x114d9b74

function read(bytes: Bytes, at: number, limit: number): Element {
  const sizeAt = at + width(bytes[at])
  check(sizeAt - at <= 4)
  const id = number(bytes, at, sizeAt)
  const n = width(bytes[sizeAt])
  const start = sizeAt + n
  check(n <= 8 && start <= limit)
  const mask = 255 >> n
  const open =
    (bytes[sizeAt] & mask) === mask && bytes.subarray(sizeAt + 1, start).every(b => b === 255)
  check(!open || id === SEGMENT || id === CLUSTER)
  const end = open ? limit : start + number(bytes, sizeAt, start, mask)
  check(end <= limit)
  return { id, sizeAt, start, end, open }
}

function fields(bytes: Bytes, parent: Element) {
  const found = new Map<number, Element>()
  for (let at = parent.start; at < parent.end;) {
    const child = read(bytes, at, parent.end)
    check(found.size < 128 && !found.has(child.id))
    found.set(child.id, child)
    at = child.end
  }
  return found
}

// RFC 6716 section 3.1. The TOC tells both the frame length and frame count.
function opusMs(bytes: Bytes, at: number, end: number) {
  check(at < end)
  const toc = bytes[at]
  const mode = toc >> 3
  const ms =
    mode >= 16 ? 2.5 * 2 ** (mode & 3) : mode >= 12 ? 10 << (mode & 1) : [10, 20, 40, 60][mode & 3]
  const count = (toc & 3) === 3 && at + 1 < end ? bytes[at + 1] & 63 : [1, 2, 2, 0][toc & 3]
  check(count && ms * count <= 120)
  return ms * count
}

export function recordedWebm(bytes: Bytes): BlobPart[] {
  const uint = (field?: Element) => {
    check(field)
    return number(bytes, field.start, field.end)
  }
  const text = (field?: Element) =>
    field &&
    String.fromCharCode(...bytes.subarray(field.start, Math.min(field.end, field.start + 12)))
  const head = read(bytes, 0, bytes.length)
  check(head.id === SIGNATURE && text(fields(bytes, head).get(0x4282)) === 'webm')
  const segment = read(bytes, head.end, bytes.length)
  check(segment.id === SEGMENT && segment.end === bytes.length)
  let canExtend = segment.open
  let checksummed = false
  let placeholder: DataView | undefined
  let info: Element | undefined
  let scale = 1_000_000
  let duration = 0
  let audio = 0
  let latest = -1
  let end = 0
  let budget = 200_000
  for (let at = segment.start; at < segment.end;) {
    const el = read(bytes, at, segment.end)
    check(--budget > 0 && el.id !== SEGMENT)
    at = el.end
    if (el.id === INFO) {
      check(!info)
      info = el
      const data = fields(bytes, el)
      if (data.has(0xbf)) checksummed = true
      if (data.has(0x2ad7b1)) scale = uint(data.get(0x2ad7b1))
      check(scale)
      const declared = data.get(0x4489)
      if (declared) {
        const size = declared.end - declared.start
        check(size === 4 || size === 8)
        const value = new DataView(bytes.buffer, bytes.byteOffset + declared.start, size)
        duration = size === 4 ? value.getFloat32(0) : value.getFloat64(0)
        if (duration === 0) placeholder = value
        else check(duration * scale >= 1e6 && duration * scale <= 86400e9)
      }
    } else if (el.id === TRACKS) {
      const entry = fields(bytes, el).get(0xae)
      check(!audio && entry)
      const track = fields(bytes, entry)
      const codec = track.get(0x63a2)
      const sound = track.get(0xe1)
      check(uint(track.get(0x83)) === 2 && text(track.get(0x86)) === 'A_OPUS')
      check(sound && !track.has(0xe0) && !track.has(0x6d80))
      const channels = fields(bytes, sound).get(0x9f)
      if (channels) check(uint(channels) > 0 && uint(channels) <= 255)
      check(
        codec &&
          codec.end - codec.start >= 19 &&
          text(codec)?.startsWith('OpusHead') &&
          bytes[codec.start + 9]
      )
      audio = uint(track.get(0xd7))
    } else if (el.id === CLUSTER) {
      check(info && audio)
      let base: number | undefined
      let seen = false
      at = el.start
      while (at < el.end) {
        const child = read(bytes, at, el.end)
        check(--budget > 0)
        if (el.open && [CLUSTER, INFO, TRACKS, CUES, SEEK, 0x1254c367].includes(child.id)) break
        at = child.end
        if (child.id === 0xe7) {
          check(base === undefined)
          base = uint(child)
        }
        if (child.id !== 0xa3 && child.id !== 0xa0) continue
        const block = child.id === 0xa3 ? child : fields(bytes, child).get(0xa1)
        check(base !== undefined && block)
        const n = width(bytes[block.start])
        const time = block.start + n
        check(number(bytes, block.start, time, 255 >> n) === audio && time + 3 < block.end)
        check(!(bytes[time + 2] & 0x76))
        const stamp = base + new DataView(bytes.buffer, bytes.byteOffset + time, 2).getInt16(0)
        check(stamp >= 0 && (!duration || stamp <= duration))
        latest = Math.max(latest, stamp)
        end = Math.max(end, stamp + (opusMs(bytes, time + 3, block.end) * 1e6) / scale)
        seen = true
      }
      check(seen)
    } else if (el.id === 0xbf) checksummed = true
    else if (el.id === SEEK || el.id === CUES) canExtend = false
  }
  check(info && latest >= 0 && end * scale >= 1e6 && end * scale <= 86400e9)
  if (duration) return [bytes]
  // Firefox reserves a zero Duration alongside a SeekHead. Only replace
  // its payload, preserving the field width and every existing offset.
  if (placeholder) {
    check(!checksummed)
    if (placeholder.byteLength === 4) placeholder.setFloat32(0, end)
    else placeholder.setFloat64(0, end)
    return [bytes]
  }
  // Never shift indexed offsets in a seekable file.
  if (!canExtend || checksummed) {
    check(latest * scale >= 1e6)
    return [bytes]
  }
  const extra = new Uint8Array([0x44, 0x89, 0x88, 0, 0, 0, 0, 0, 0, 0, 0])
  new DataView(extra.buffer).setFloat64(3, end)
  const length = info.end - info.start + extra.length
  const size = new Uint8Array(4)
  new DataView(size.buffer).setUint32(0, 0x10000000 + length)
  return [
    bytes.subarray(0, info.sizeAt),
    size,
    bytes.subarray(info.start, info.end),
    extra,
    bytes.subarray(info.end),
  ]
}
