// Safari's microphone recorder can return fragmented AAC. Posts require a
// self-contained MP4. Keep the encoded samples and turn their fragment runs
// into one ordinary chunk. Only handles the recorder's single audio track.
type Bytes = Uint8Array<ArrayBuffer>

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error('Invalid AAC recording')
}

const view = (b: Bytes) => new DataView(b.buffer, b.byteOffset, b.length)
const uint = (b: Bytes, at: number) => view(b).getUint32(at)
const long = (b: Bytes, at: number) => Number(view(b).getBigUint64(at))
const name = (b: Bytes, at: number) => String.fromCharCode(...b.subarray(at, at + 4))

function words(...numbers: number[]) {
  const bytes = new Uint8Array(numbers.length * 4)
  const out = view(bytes)
  numbers.forEach((n, i) => out.setUint32(i * 4, n))
  return bytes
}

function box(type: string, ...parts: Bytes[]) {
  const bytes = new Uint8Array(parts.reduce((n, b) => n + b.length, 8))
  view(bytes).setUint32(0, bytes.length)
  bytes.set(new TextEncoder().encode(type), 4)
  let at = 8
  for (const part of parts) {
    bytes.set(part, at)
    at += part.length
  }
  return bytes
}

interface Atom {
  type: string
  start: number
  body: Bytes
}

function atoms(b: Bytes) {
  const result: Atom[] = []
  for (let at = 0; at < b.length;) {
    const type = name(b, at + 4)
    const size = uint(b, at)
    const header = size === 1 ? 16 : 8
    const length =
      size === 1 ? long(b, at + 8) : size === 0 && type === 'mdat' ? b.length - at : size
    check(result.length < 4096 && length >= header && length <= b.length - at)
    result.push({ type, start: b.byteOffset + at, body: b.subarray(at + header, at + length) })
    at += length
  }
  return result
}

function one(list: Atom[], type: string) {
  const found = list.filter(a => a.type === type)
  check(found.length === 1)
  return found[0].body
}

function entry(b: Bytes, type: string) {
  const entries = atoms(b.subarray(8))
  check(uint(b, 0) === 0 && uint(b, 4) === 1 && entries.length === 1)
  return one(entries, type)
}

interface Audio {
  sizes: number[]
  times: number[]
  parts: Bytes[]
  ticks: number
}

const MAX_SAMPLES = 100_000

function addTime(audio: Audio, count: number, delta: number) {
  check(count && delta)
  audio.ticks += count * delta
  check(audio.ticks <= 0xffffffff)
  const { times } = audio
  if (times.at(-1) === delta) times[times.length - 2] += count
  else times.push(count, delta)
}

// A fragmented movie can already have samples in its ordinary sample table.
// Read those chunks before appending the fragment runs. Offsets refer to the
// complete input file, and each chunk must fit in one of its media boxes.
function movieSamples(file: Atom[], tables: Atom[], audio: Audio) {
  const media = file.filter(a => a.type === 'mdat' && a.body.length)
  if (!media.length) {
    // Recorder initialization segments can omit the empty tables.
    for (const { type, body } of tables) {
      if (type === 'stsz' || type === 'stz2') check(uint(body, 8) === 0)
      if (['stts', 'stsc', 'stco', 'co64'].includes(type)) check(uint(body, 4) === 0)
    }
    return
  }
  check(media.length <= 16 && !tables.some(a => a.type === 'stz2'))
  const sizes = one(tables, 'stsz')
  const fixed = uint(sizes, 4)
  const total = uint(sizes, 8)
  check(uint(sizes, 0) === 0 && total && total <= MAX_SAMPLES)
  check(sizes.length === 12 + (fixed ? 0 : total * 4))
  const records = (type: string, width: number) => {
    const b = one(tables, type)
    const count = uint(b, 4)
    check(uint(b, 0) === 0 && count && count <= total && b.length === 8 + count * width)
    return b
  }
  const stts = records('stts', 8)
  let timed = 0
  for (let at = 8; at < stts.length; at += 8) {
    const count = uint(stts, at)
    timed += count
    addTime(audio, count, uint(stts, at + 4))
  }
  check(timed === total)

  const runs = records('stsc', 12)
  const wide = tables.some(a => a.type === 'co64')
  check(!wide || !tables.some(a => a.type === 'stco'))
  const width = wide ? 8 : 4
  const offsets = records(wide ? 'co64' : 'stco', width)
  let run = 8
  let perChunk = 0
  let end = 0
  for (let at = 8; at < offsets.length; at += width) {
    if (run < runs.length && uint(runs, run) === 1 + (at - 8) / width) {
      perChunk = uint(runs, run + 4)
      check(uint(runs, run + 8) === 1)
      run += 12
    }
    check(perChunk && perChunk <= total - audio.sizes.length)
    const start = file[0].start + (wide ? long(offsets, at) : uint(offsets, at))
    check(start >= end)
    end = start
    for (let n = 0; n < perChunk; n++) {
      const size = fixed || uint(sizes, 12 + audio.sizes.length * 4)
      check(size)
      audio.sizes.push(size)
      end += size
    }
    const data = media.find(
      ({ body }) => start >= body.byteOffset && end <= body.byteOffset + body.length
    )?.body
    check(data)
    audio.parts.push(data.subarray(start - data.byteOffset, end - data.byteOffset))
  }
  check(run === runs.length && audio.sizes.length === total)
}

function fragments(file: Atom[], first: number, trex: Bytes, trackId: number, audio: Audio) {
  const { sizes, parts } = audio
  check(uint(trex, 4) === trackId)
  for (let i = first; i < file.length; i++) {
    const moof = file[i]
    if (moof.type !== 'moof') {
      check(moof.type !== 'mdat' || !moof.body.length)
      continue
    }
    const mdat = file[++i]
    check(mdat?.type === 'mdat')
    const track = atoms(one(atoms(moof.body), 'traf'))
    check(track.some(a => a.type === 'trun'))
    const tfhd = one(track, 'tfhd')
    const flags = uint(tfhd, 0)
    check(uint(tfhd, 4) === trackId && !(flags & 0x10000))
    const base = flags & 1 ? file[0].start + long(tfhd, 8) : moof.start
    let at = flags & 1 ? 16 : 8
    check((flags & 2 ? uint(tfhd, at) : uint(trex, 8)) === 1)
    if (flags & 2) at += 4
    const duration = flags & 8 ? uint(tfhd, at) : uint(trex, 12)
    const size = flags & 16 ? uint(tfhd, at + (flags & 8 ? 4 : 0)) : uint(trex, 16)
    let offset = base
    for (const { type, body } of track) {
      if (type !== 'trun') continue
      const mode = uint(body, 0)
      const count = uint(body, 4)
      check(count > 0 && count <= MAX_SAMPLES - sizes.length)
      const start = mode & 1 ? base + view(body).getInt32(8) : offset
      check(start >= offset)
      offset = start
      let pos = 8 + (mode & 1 ? 4 : 0) + (mode & 4 ? 4 : 0)
      for (let index = 0; index < count; index++) {
        const delta = mode & 0x100 ? uint(body, pos) : duration
        if (mode & 0x100) pos += 4
        const bytes = mode & 0x200 ? uint(body, pos) : size
        if (mode & 0x200) pos += 4
        if (mode & 0x400) pos += 4
        if (mode & 0x800) {
          check(uint(body, pos) === 0)
          pos += 4
        }
        check(bytes)
        sizes.push(bytes)
        offset += bytes
        addTime(audio, 1, delta)
      }
      const data = mdat.body
      check(
        pos === body.length && start >= data.byteOffset && offset <= data.byteOffset + data.length
      )
      parts.push(data.subarray(start - data.byteOffset, offset - data.byteOffset))
    }
  }
  check(sizes.length)
}

// Movie and media clocks can differ. Version 1 widens both creation dates
// and the duration. tkhd uses the movie clock.
function timing(b: Bytes, header = false) {
  const wide = b[0] === 1
  check((wide || b[0] === 0) && b.length >= (header ? 84 : 24) + (wide ? 12 : 0))
  const at = (wide ? 24 : 16) + (header ? 4 : 0)
  return {
    scaleOrId: uint(b, wide ? 20 : 12),
    ticks: wide ? long(b, at) : uint(b, at),
    set(ticks: number) {
      check(ticks > 0 && ticks < 0xffffffff)
      if (wide) view(b).setBigUint64(at, BigInt(ticks))
      else view(b).setUint32(at, ticks)
    },
  }
}

function table(type: string, values: number[], count: number) {
  const bytes = new Uint8Array(values.length * 4)
  const out = view(bytes)
  values.forEach((v, i) => out.setUint32(i * 4, v))
  return box(type, type === 'stsz' ? words(0, 0, count) : words(0, count), bytes)
}

export function recordedMp4(bytes: Bytes): BlobPart[] {
  const file = atoms(bytes)
  const brand = one(file, 'ftyp')
  check(file[0].type === 'ftyp' && brand.length >= 8)
  const movie = atoms(one(file, 'moov'))
  const track = atoms(one(movie, 'trak'))
  const media = atoms(one(track, 'mdia'))
  const handler = one(media, 'hdlr')
  check(name(handler, 8) === 'soun')
  const info = atoms(one(media, 'minf'))
  const reference = entry(one(atoms(one(info, 'dinf')), 'dref'), 'url ')
  check(reference.length === 4 && uint(reference, 0) === 1)
  const samples = atoms(one(info, 'stbl'))
  const stsd = one(samples, 'stsd')
  const audio = entry(stsd, 'mp4a')
  check(view(audio).getUint16(6) === 1 && view(audio).getUint16(16) > 0)
  const config = one(atoms(audio.subarray(28)), 'esds')
  check(config.length >= 20 && uint(config, 0) === 0 && config[4] === 3)

  const mvhd = one(movie, 'mvhd')
  const tkhd = one(track, 'tkhd')
  const mdhd = one(media, 'mdhd')
  const main = timing(mvhd)
  const stream = timing(mdhd)
  const header = timing(tkhd, true)
  check(mvhd.length >= (mvhd[0] ? 112 : 100) && main.scaleOrId && stream.scaleOrId)
  const first = file.findIndex(a => a.type === 'moof')
  const initial = first < 0 ? file.length : first
  const collected: Audio = { sizes: [], times: [], parts: [], ticks: 0 }
  movieSamples(file.slice(0, initial), samples, collected)
  if (collected.ticks) check(collected.ticks === stream.ticks)
  if (!movie.some(a => a.type === 'mvex')) {
    check(first < 0 && collected.ticks)
    check(/^(isom|iso[2-9]|mp4[12]|M4A )$/.test(name(brand, 0)) && brand.length % 4 === 0)
    check(Math.abs(header.ticks - main.ticks) <= 1)
    check(main.ticks >= main.scaleOrId / 1000 && main.ticks <= 86400 * main.scaleOrId)
    check(stream.ticks && stream.ticks <= 86400 * stream.scaleOrId)
    return [bytes]
  }

  const defaults = one(atoms(one(movie, 'mvex')), 'trex')
  fragments(file, initial, defaults, header.scaleOrId, collected)
  const { sizes, times, parts, ticks } = collected
  const length = Math.round((ticks * main.scaleOrId) / stream.scaleOrId)
  check(length >= main.scaleOrId / 1000 && length <= 86400 * main.scaleOrId)
  main.set(length)
  header.set(length)
  stream.set(ticks)

  const ftyp = box('ftyp', new TextEncoder().encode('M4A \0\0\0\0isommp42M4A '))
  const tables = box(
    'stbl',
    box('stsd', stsd),
    table('stts', times, times.length / 2),
    box('stsc', words(0, 1, 1, sizes.length, 1)),
    table('stsz', sizes, sizes.length),
    box('stco', words(0, 1, ftyp.length + 8))
  )
  const minf = box('minf', box('smhd', words(0, 0)), box('dinf', one(info, 'dinf')), tables)
  const mdia = box('mdia', box('mdhd', mdhd), box('hdlr', handler), minf)
  const moov = box('moov', box('mvhd', mvhd), box('trak', box('tkhd', tkhd), mdia))
  const mdat = words(8 + parts.reduce((n, part) => n + part.length, 0), 0x6d646174)
  return [ftyp, mdat, ...parts, moov]
}
