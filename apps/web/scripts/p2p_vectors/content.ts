// The content checks of p2p/content.ts: what an event of each kind may carry.
import {
  attsOf,
  checkContent,
  contentMax,
  copyFiles,
  filesOf,
  fitContent,
  fitForward,
  isAttachment,
  isCallId,
  isEventId,
  isTypeName,
  LIMITS,
  previewHidden,
  readFwdSrc,
  removedCardKey,
  replyPings,
  shownReaction,
  sizeOf,
  TARGETED,
  type Content,
} from '../../app/lib/p2p/content'
import { isRecord } from '../../app/lib/bytes'
import { canonical, b64u } from '../../app/lib/p2p/canonical'
import { sha256 } from '../../app/lib/crypto/hash'
import { blockCount, BLOCK, EMPTY_ROOT } from '../../app/lib/p2p/hashing'
import { bytesOfName, digestOf, id } from './fixed'

const hashOf = (c: unknown): string | null => {
  try {
    return b64u(sha256(new TextEncoder().encode(canonical(c))))
  } catch {
    return null
  }
}

const E = digestOf('target')
const att = (name: string, size = 1234, more: Record<string, unknown> = {}) => ({
  h: digestOf(`file ${name}`),
  size,
  blocks: blockCount(size),
  name,
  mime: 'image/png',
  ...more,
})
const thumb = (n: number) => b64u(bytesOfName('thumb', n))
const callId = b64u(bytesOfName('call', 16))

const ATTACHMENTS: [string, unknown][] = [
  ['a file', att('a.png')],
  [
    'every optional field',
    att('a.png', 5 * BLOCK + 1, { spoiler: true, w: 640, h_px: 480, dur: 9, thumb: thumb(64) }),
  ],
  ['an unknown field', att('a.png', 10, { caption: 'x' })],
  ['an empty file', { ...att('empty', 0), h: EMPTY_ROOT }],
  ['an empty file under another root', att('empty', 0)],
  ['a block count that does not match', { ...att('a.png', BLOCK + 1), blocks: 1 }],
  ['a name of spaces', att('   ')],
  ['a name of 255 characters', att('n'.repeat(255))],
  ['a name of 256 characters', att('n'.repeat(256))],
  ['a name of 255 characters over 1024 bytes', att('\u{1f600}'.repeat(255))],
  ['a name of 256 bytes in 128 characters', att('\u00e9'.repeat(128))],
  ['a mime type with a space', att('a', 1, { mime: 'image/ png' })],
  ['an empty mime type', att('a', 1, { mime: '' })],
  ['a mime type of 128 characters', att('a', 1, { mime: 'x'.repeat(128) })],
  ['spoiler false', att('a', 1, { spoiler: false })],
  ['a width of zero', att('a', 1, { w: 0 })],
  ['a width past the limit', att('a', 1, { w: LIMITS.dims + 1 })],
  ['a fractional duration', att('a', 1, { dur: 1.5 })],
  ['an empty thumbnail', att('a', 1, { thumb: '' })],
  ['a thumbnail at its limit', att('a', 1, { thumb: thumb(LIMITS.thumb) })],
  ['a thumbnail past its limit', att('a', 1, { thumb: thumb(LIMITS.thumb + 1) })],
  ['a thumbnail that is not base64url', att('a', 1, { thumb: '!!' })],
  ['a negative size', att('a', -1)],
  ['a root of 31 bytes', { ...att('a'), h: b64u(bytesOfName('short', 31)) }],
  ['without its mime type', (({ mime: _m, ...rest }) => rest)(att('a'))],
  ['not an object', 'a.png'],
]

const fwd = (more: Record<string, unknown> = {}) => ({
  name: 'Vera',
  ts: 1_762_400_000_000,
  body: 'forwarded',
  ...more,
})

const CONTENTS: [string, string, unknown][] = [
  ['a message', 'msg', { body: 'hello' }],
  [
    'a message with every field',
    'msg',
    {
      body: 'hello @all',
      ch: b64u(bytesOfName('channel', 8)),
      everyone: true,
      reply: E,
      thread: digestOf('root'),
      mentions: [id('ik vera'), id('ik mallory')],
      att: [att('a.png'), att('b.png')],
    },
  ],
  ['a message with an unknown field', 'msg', { body: 'hello', flair: { x: 1 } }],
  ['an empty body', 'msg', { body: '' }],
  ['a body of spaces', 'msg', { body: '   ' }],
  ['an empty body with a file', 'msg', { body: '', att: [att('a.png')] }],
  ['an empty body with a forward', 'msg', { body: '', fwd: fwd() }],
  ['a body at its limit', 'msg', { body: 'x'.repeat(LIMITS.body) }],
  ['a body past its limit', 'msg', { body: 'x'.repeat(LIMITS.body + 1) }],
  ['a body of astral characters at its limit', 'msg', { body: '\u{1f600}'.repeat(LIMITS.body) }],
  ['a body that is not text', 'msg', { body: 7 }],
  ['without a body', 'msg', { text: 'hello' }],
  ['everyone false', 'msg', { body: 'x', everyone: false }],
  ['a reply that is no event id', 'msg', { body: 'x', reply: 'abc' }],
  ['a thread that is no event id', 'msg', { body: 'x', thread: 5 }],
  ['a channel id with a slash', 'msg', { body: 'x', ch: 'a/b' }],
  ['a mention twice', 'msg', { body: 'x', mentions: [id('ik vera'), id('ik vera')] }],
  ['a mention that is no key', 'msg', { body: 'x', mentions: ['vera'] }],
  [
    '21 mentions',
    'msg',
    { body: 'x', mentions: Array.from({ length: 21 }, (_, i) => id(`m${i}`)) },
  ],
  [
    '20 mentions',
    'msg',
    { body: 'x', mentions: Array.from({ length: 20 }, (_, i) => id(`m${i}`)) },
  ],
  ['files and a forward', 'msg', { body: 'x', att: [att('a')], fwd: fwd() }],
  ['an empty file list', 'msg', { body: 'x', att: [] }],
  ['the same file twice', 'msg', { body: 'x', att: [att('a'), att('a')] }],
  ['51 files', 'msg', { body: 'x', att: Array.from({ length: 51 }, (_, i) => att(`f${i}`)) }],
  [
    'a forward with files and its place',
    'msg',
    {
      body: '',
      fwd: fwd({ att: [att('a')], ev: E, src: { rn: 'Room', cn: 'general' } }),
    },
  ],
  ['a forward without its time', 'msg', { body: '', fwd: { name: 'Vera', body: 'x' } }],
  ['a forward with a long name', 'msg', { body: '', fwd: fwd({ name: 'n'.repeat(65) }) }],
  ['an edit', 'edit', { target: E, body: 'fixed' }],
  ['an edit with an unknown field', 'edit', { target: E, body: 'fixed', why: 'typo' }],
  ['an edit to nothing', 'edit', { target: E, body: ' ' }],
  ['an edit without a target', 'edit', { body: 'fixed' }],
  ['a redaction', 'redact', { target: E }],
  ['a redaction of no event', 'redact', { target: 'x' }],
  ['a reaction', 'react', { target: E, key: '\u{1f44d}', on: true }],
  ['a reaction taken back', 'react', { target: E, key: '\u{1f44d}', on: false }],
  ['a reaction with a key that is no emoji', 'react', { target: E, key: 'plus-one', on: true }],
  ['a reaction with an empty key', 'react', { target: E, key: '', on: true }],
  ['a reaction without on', 'react', { target: E, key: 'x' }],
  ['a reaction on a line', 'line_react', { target: E, key: '\u{1f44d}', on: true }],
  ['a pin', 'pin', { target: E, on: true }],
  ['a pin with on as a number', 'pin', { target: E, on: 1 }],
  ['a move', 'move', {}],
  ['a move with fields', 'move', { anything: [1, 2] }],
  ['a call that ended', 'call', { id: callId, video: false, outcome: 'ended', dur: 61 }],
  ['a call that was missed', 'call', { id: callId, video: true, outcome: 'missed' }],
  ['a call with a newer outcome', 'call', { id: callId, video: true, outcome: 'transferred' }],
  ['an ended call without a duration', 'call', { id: callId, video: false, outcome: 'ended' }],
  [
    'an ended call past the longest',
    'call',
    { id: callId, video: false, outcome: 'ended', dur: LIMITS.callDur + 1 },
  ],
  ['a call with a short id', 'call', { id: 'AAAA', video: false, outcome: 'missed' }],
  ['a kind this version does not know', 'sticker', { pack: 'x', n: 3 }],
  ['an unknown kind with a body that is no text', 'sticker', { body: 7, target: 9 }],
  ['content that is an array', 'msg', ['hello']],
  ['content that is text', 'msg', 'hello'],
  ['a float in an unknown field', 'msg', { body: 'x', ratio: 0.5 }],
  ['text that is not NFC in an unknown field', 'msg', { body: 'x', note: 'e\u0301' }],
]

const big = (n: number) => 'x'.repeat(n)

export const contentVectors = () => ({
  v: 1,
  limits: LIMITS,
  targeted: TARGETED,
  attachments: ATTACHMENTS.map(([name, a]) => ({ name, att: a, ok: isAttachment(a) })),
  // `ok`: checkContent; `hash`: the content hash, null when the content has no canonical form.
  contents: CONTENTS.map(([name, type, c]) => ({
    name,
    type,
    c,
    ok: checkContent(type, c),
    size: Number.isFinite(sizeOf(c)) ? sizeOf(c) : null,
    max: contentMax(c),
    hash: hashOf(c),
    atts: isRecord(c) ? attsOf(c as Content) : [],
    files: isRecord(c) ? filesOf(type, c) : [],
    copy_files: copyFiles(c).map(a => a.h),
    reply_pings: replyPings(c),
    shown_reaction: shownReaction(c),
    removed_card: removedCardKey(c),
    preview_hidden: previewHidden(c) ?? null,
  })),
  type_names: [
    'msg',
    'line_react',
    '',
    'a'.repeat(32),
    'a'.repeat(33),
    'Msg',
    'a-b',
    'a.b',
    '9lives',
    7,
    null,
  ].map(x => ({ x, ok: isTypeName(x) })),
  ids: [E, callId, 'x', '', 5, b64u(bytesOfName('long', 33))].map(x => ({
    x,
    event: isEventId(x),
    call: isCallId(x),
  })),
  forward_places: [
    fwd(),
    fwd({ ev: E, src: { dm: true, rn: 'ignored' } }),
    fwd({ ev: 'bad', src: { rn: ' Room ', cn: '' } }),
    fwd({ src: { rn: 'r'.repeat(65), cn: 'general' }, att: [att('a')] }),
    fwd({ att: ['nope'] }),
    { ts: 1.5, body: 9 },
    null,
  ].map(f => ({ fwd: f, place: readFwdSrc(f) })),
  // What a sender drops so a message fits: `fit` is null when it still does not.
  fits: [
    { body: 'x' },
    {
      body: 'x',
      prev: [
        { url: 'a', thumb: big(9000) },
        { url: 'b', thumb: big(9000), w: 1, h: 2 },
      ],
    },
    {
      body: 'x',
      prev: [
        { url: 'a', title: big(9000) },
        { url: 'b', title: big(9000) },
      ],
    },
    {
      body: 'x',
      att: Array.from({ length: 12 }, (_, i) => att(`f${i}`, 1, { thumb: thumb(LIMITS.thumb) })),
    },
    { body: big(LIMITS.content), prev: ['x'] },
    { body: big(LIMITS.content + 1) },
  ].map(c => {
    const fit = fitContent(c as { att?: { thumb?: string }[]; prev?: unknown })
    return {
      size: sizeOf(c),
      hash: hashOf(c),
      fit_hash: fit ? hashOf(fit) : null,
      fit_size: fit ? sizeOf(fit) : null,
    }
  }),
  forward_fits: [
    { body: '', fwd: fwd({ ev: E, src: { rn: 'Room' } }) },
    {
      body: big(3900),
      fwd: fwd({
        body: big(4000),
        ev: E,
        src: { rn: big(60), cn: big(60) },
        name: big(64),
        pad: big(8150),
      }),
    },
    { body: big(3900), fwd: fwd({ body: big(4000), ev: E, src: { rn: big(60) }, pad: big(8300) }) },
  ].map(c => {
    const fit = fitForward(c as never) as { fwd?: Record<string, unknown> }
    return { c, kept: Object.keys(fit.fwd ?? {}).sort(), size: sizeOf(fit) }
  }),
})
