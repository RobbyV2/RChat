// Session framing of p2p/frames.ts: frames, AES-256-GCM, chunks and messages.
import {
  CAPS_MAX,
  chunk,
  CHUNK_DATA,
  dataPayload,
  decodeFrame,
  decodeMessage,
  encodeFrame,
  encodeMessage,
  FRAME_MAX,
  FrameType,
  gcmOpen,
  gcmSeal,
  HANDSHAKE_MAX,
  HANDSHAKE_WIRE_MAX,
  HEADER,
  knownFrame,
  MESSAGE_MAX,
  nonceOf,
  parseData,
  readCaps,
  Reassembler,
  WIRE_MAX,
  type Message,
} from '../../app/lib/p2p/frames'
import { b64u, utf8 } from '../../app/lib/p2p/canonical'
import { sha256 } from '../../app/lib/crypto/hash'
import { bytesOfName, errorOf, errorOfAsync, hex, patternBytes } from './fixed'

const frame = (type: number, len: number, declared = len) => {
  const out = new Uint8Array(HEADER + len)
  out[0] = type
  new DataView(out.buffer).setUint32(1, declared)
  return out
}

const be = (hexText: string) => Uint8Array.from(Buffer.from(hexText, 'hex'))

const MESSAGES: Message[] = [
  { t: 'ping' },
  { t: 'note', n: 1, text: 'hello' },
  {
    t: 'note',
    text: 'quote " backslash \\ slash / tab \t newline \n nul \u0000 bell \u0007 del \u007f',
  },
  { t: 'note', text: '\u00e9 e\u0301 \ud83d\ude00 \u2028 \u2029 \ufeff \ud800 lone' },
  { t: 'note', n: -0, big: 9007199254740991, neg: -42, list: [1, [2, {}], null, true, false] },
  { t: 'note', nested: { z: 1, a: { y: 2, b: 3 } }, last: '' },
  { t: 'x'.repeat(32) },
]

const TEXTS: string[] = [
  '{"t":"ping"}',
  ' { "t" : "ping" , "extra" : [1, 2.5, 1e3] } ',
  '{"t":"ping","t":"pong"}',
  '{"t":""}',
  `{"t":"${'x'.repeat(33)}"}`,
  '{"t":7}',
  '{"type":"ping"}',
  '["t","ping"]',
  'null',
  '"ping"',
  '{"t":"ping"',
  '',
  '{"t":"a\\ud800b"}',
]

const CAPS: unknown[] = [
  undefined,
  [],
  ['pd', 'ps'],
  Array.from({ length: 17 }, (_, i) => `c${i}`),
  [...Array.from({ length: 16 }, (_, i) => `c${i}`), 7],
  ['pd', 7],
  'pd',
  null,
  { 0: 'pd' },
]

export const framesVectors = async () => {
  const key = bytesOfName('gcm key', 32)
  const seals = []
  for (const [counter, len] of [
    [0, 0],
    [0, 1],
    [1, 16],
    [255, 17],
    [2 ** 32, 100],
    [Number.MAX_SAFE_INTEGER - 1, 5],
  ]) {
    const pt = bytesOfName(`gcm ${len}`, len)
    const ct = await gcmSeal(key, nonceOf(counter), pt)
    const bad = ct.map((b, i) => (i === ct.length - 1 ? b ^ 1 : b))
    seals.push({
      key: b64u(key),
      counter,
      nonce: hex(nonceOf(counter)),
      pt: b64u(pt),
      ct: b64u(ct),
      data: b64u(dataPayload(counter & 3, counter, ct)),
      opened: b64u(await gcmOpen(key, nonceOf(counter), ct)),
      tampered: (await errorOfAsync(() => gcmOpen(key, nonceOf(counter), bad))) !== null,
      other_counter: (await errorOfAsync(() => gcmOpen(key, nonceOf(counter + 1), ct))) !== null,
    })
  }

  const frames: [string, Uint8Array][] = [
    ['a data frame', encodeFrame(FrameType.Data, bytesOfName('payload', 40))],
    ['an empty payload', encodeFrame(FrameType.H1, new Uint8Array(0))],
    ['a type this version does not know', frame(99, 12)],
    ['type 0', frame(0, 3)],
    ['shorter than a header', be('10000000')],
    ['a length that is too long', frame(16, 10, 11)],
    ['a length that is too short', frame(16, 10, 9)],
    ['the largest data frame', frame(16, WIRE_MAX - HEADER)],
    ['one byte past the largest data frame', frame(16, WIRE_MAX - HEADER + 1)],
    ['the largest handshake frame', frame(2, HANDSHAKE_MAX)],
    ['one byte past the largest handshake frame', frame(2, HANDSHAKE_MAX + 1)],
    ['a bulk frame over the data limit', frame(32, WIRE_MAX - HEADER + 1)],
    ['an unknown type over the data limit', frame(99, WIRE_MAX - HEADER + 1)],
  ]

  const datas: [string, Uint8Array][] = [
    ['epoch 0, counter 0', dataPayload(0, 0, new Uint8Array(16))],
    ['epoch 255', dataPayload(255, 77, bytesOfName('ct', 30))],
    ['epoch 256 wraps', dataPayload(256, 1, new Uint8Array(16))],
    ['the largest counter', dataPayload(1, Number.MAX_SAFE_INTEGER, new Uint8Array(16))],
    ['a counter past the largest', be(`01${'0020000000000000'}${'00'.repeat(16)}`)],
    ['a counter of all ones', be(`01${'ff'.repeat(8)}${'00'.repeat(16)}`)],
    ['shorter than a tag', be(`01${'00'.repeat(8)}${'00'.repeat(15)}`)],
    ['empty', new Uint8Array(0)],
  ]

  const chunked = [
    0,
    1,
    CHUNK_DATA - 1,
    CHUNK_DATA,
    CHUNK_DATA + 1,
    3 * CHUNK_DATA,
    100_000,
    MESSAGE_MAX,
  ].map(len => {
    const msg = patternBytes(len, len)
    const parts = chunk(msg)
    const r = new Reassembler()
    let whole: Uint8Array | null = null
    for (const p of parts) whole = r.push(p)
    return {
      len,
      seed: len,
      digest: b64u(sha256(msg)),
      count: parts.length,
      // The header of every chunk and the digest of all of them laid end to end.
      heads: parts.length <= 8 ? parts.map(p => hex(p.subarray(0, 5))) : null,
      last_head: hex(parts[parts.length - 1].subarray(0, 5)),
      last_len: parts[parts.length - 1].length,
      parts_digest: b64u(sha256(Buffer.concat(parts))),
      whole: whole !== null && b64u(sha256(whole)) === b64u(sha256(msg)),
    }
  })

  const pushes: [string, string[], number?][] = [
    ['one chunk', ['0000000001aabb']],
    ['two chunks', ['0000000000aa', '0000000101bb']],
    ['a chunk that skips', ['0000000000aa', '0000000201bb']],
    ['a first chunk that is not 0', ['0000000101aa']],
    ['a flag that is neither 0 nor 1', ['0000000002aa']],
    ['shorter than a chunk header', ['00000000']],
    ['an empty last chunk', ['0000000000aa', '0000000101']],
    ['an empty message', ['0000000001']],
    ['past the largest message', ['0000000000aabbcc', '0000000101dd'], 3],
    ['at the largest message', ['0000000000aabb', '0000000101dd'], 3],
    ['a second message after the first', ['0000000001aa', '0000000001bb']],
  ]

  return {
    v: 1,
    sizes: {
      header: HEADER,
      frame_max: FRAME_MAX,
      chunk_data: CHUNK_DATA,
      message_max: MESSAGE_MAX,
      wire_max: WIRE_MAX,
      handshake_max: HANDSHAKE_MAX,
      handshake_wire_max: HANDSHAKE_WIRE_MAX,
      caps_max: CAPS_MAX,
    },
    types: [...Object.values(FrameType), 0, 4, 15, 17, 34, 99, 255].map(type => ({
      type,
      known: knownFrame(type),
    })),
    // `error`: why the frame is refused; else its type and payload.
    frames: frames.map(([name, raw]) => {
      const error = errorOf(() => decodeFrame(raw))
      const f = error === null ? decodeFrame(raw) : null
      return {
        name,
        len: raw.length,
        head: hex(raw.subarray(0, Math.min(raw.length, HEADER))),
        digest: b64u(sha256(raw)),
        raw: raw.length <= 64 ? b64u(raw) : null,
        error,
        type: f ? f.type : null,
        payload_len: f ? f.payload.length : null,
      }
    }),
    gcm: seals,
    data: datas.map(([name, raw]) => {
      const error = errorOf(() => parseData(raw))
      const d = error === null ? parseData(raw) : null
      return {
        name,
        raw: hex(raw),
        error,
        epoch: d ? d.epoch : null,
        counter: d ? d.counter : null,
        ct_len: d ? d.ct.length : null,
      }
    }),
    chunks: chunked,
    // Chunk plaintexts pushed in order (`max`: the largest message taken): what each push
    // answers (a message in hex, null for "more to come") or the error that ends it.
    reassembly: pushes.map(([name, parts, max]) => {
      const r = new Reassembler(max)
      const out: (string | null)[] = []
      let error: string | null = null
      for (const p of parts) {
        error = errorOf(() => {
          const whole = r.push(be(p))
          out.push(whole ? hex(whole) : null)
        })
        if (error) break
      }
      return { name, parts, max: max ?? null, out, error }
    }),
    // Messages as this build writes them.
    messages: MESSAGES.map(m => ({
      msg: m,
      text: new TextDecoder().decode(encodeMessage(m)),
      bytes: hex(encodeMessage(m)),
    })),
    // Texts as a peer could send them: the message read, or why it is refused.
    texts: [
      ...TEXTS.map(text => ({ text, bytes: hex(utf8(text)) })),
      { text: null, bytes: 'ff7b7d' },
      { text: null, bytes: 'efbbbf7b2274223a2270696e67227d' },
    ].map(({ text, bytes }) => {
      const raw = be(bytes)
      const error = errorOf(() => decodeMessage(raw))
      return { text, bytes, error, msg: error === null ? decodeMessage(raw) : null }
    }),
    caps: CAPS.map(x => ({
      x: x === undefined ? { absent: true } : { value: x },
      caps: readCaps(x),
    })),
  }
}
