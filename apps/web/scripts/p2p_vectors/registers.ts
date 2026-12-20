// The registers members write in a P2P server's content layer (webhooks, outgoing webhooks,
// frames, follows, intake, guest moderation, announcements, visitors): what is read of each
// value, and which values the caps keep.
import { b64u } from '../../app/lib/p2p/canonical'
import { announcementContent, validAnnouncement } from '../../app/lib/p2p/announcements'
import { intakeContent, validIntake } from '../../app/lib/p2p/channel_follows'
import {
  followerOf,
  followOf,
  keptFollows,
  validFollow,
  validFollower,
} from '../../app/lib/p2p/follow_records'
import { guestModOf, keptGuestMods, validGuestMod } from '../../app/lib/p2p/guest_mod'
import { hookOf, keptHooks, postMark, validHook } from '../../app/lib/p2p/hooks'
import { keptOutHooks, OUT_EVENTS, outHookOf, validOutHook } from '../../app/lib/p2p/out_hooks'
import {
  frameLinksOf,
  frameOf,
  frameOrigin,
  keptFrames,
  validFrame,
} from '../../app/lib/p2p/room_frames'
import { parseVisitors, visitorsContent } from '../../app/lib/p2p/visitors'
import { bytesOfName, id } from './fixed'

type Fields = Record<string, unknown>

const hookId = (n: string) => b64u(bytesOfName(`hook ${n}`, 16))
const ch = (n: string) => b64u(bytesOfName(`channel ${n}`, 8))
const big = (n: number) => 'x'.repeat(n)

const HOOKS: [string, Fields][] = [
  ['a webhook', { id: hookId('a'), ch: ch('a'), name: 'Builds', keeper: id('vera') }],
  [
    'with a colour',
    { id: hookId('b'), ch: ch('a'), name: 'CI', keeper: id('vera'), av: '#A0b1C2' },
  ],
  ['a bad colour', { id: hookId('b'), ch: ch('a'), name: 'CI', keeper: id('vera'), av: 'red' }],
  ['removed', { id: hookId('c'), ch: ch('a'), gone: true }],
  ['gone false', { id: hookId('c'), ch: ch('a'), gone: false, name: 'x', keeper: id('vera') }],
  [
    'gone of another kind',
    { id: hookId('c'), ch: ch('a'), gone: 1, name: 'x', keeper: id('vera') },
  ],
  ['a blank name', { id: hookId('d'), ch: ch('a'), name: ' 　 ', keeper: id('vera') }],
  ['a long name', { id: hookId('d'), ch: ch('a'), name: big(81), keeper: id('vera') }],
  [
    '80 astral characters',
    { id: hookId('d'), ch: ch('a'), name: '\u{1f600}'.repeat(80), keeper: id('vera') },
  ],
  ['a bad keeper', { id: hookId('d'), ch: ch('a'), name: 'x', keeper: 'vera' }],
  ['a short id', { id: b64u(bytesOfName('short', 8)), ch: ch('a'), name: 'x', keeper: id('vera') }],
  ['no channel', { id: hookId('e'), name: 'x', keeper: id('vera') }],
  ['over 4 KiB', { id: hookId('f'), ch: ch('a'), name: 'x', keeper: id('vera'), pad: big(4100) }],
  ['an unknown field', { id: hookId('g'), ch: ch('a'), name: 'x', keeper: id('vera'), flair: 1 }],
]

const OUT_HOOKS: [string, Fields][] = [
  [
    'an outgoing webhook',
    {
      id: hookId('o'),
      name: 'Sync',
      keeper: id('vera'),
      events: ['message.created', 'poll.ended'],
    },
  ],
  [
    'events this version does not know',
    {
      id: hookId('o'),
      name: 'Sync',
      keeper: id('vera'),
      events: ['message.created', 'thread.made'],
    },
  ],
  ['no events', { id: hookId('o'), name: 'Sync', keeper: id('vera'), events: [] }],
  [
    'every supported event',
    { id: hookId('o'), name: 'Sync', keeper: id('vera'), events: OUT_EVENTS },
  ],
  [
    'too many events',
    { id: hookId('o'), name: 'Sync', keeper: id('vera'), events: [...OUT_EVENTS, 'another'] },
  ],
  [
    'only unknown events at the limit',
    {
      id: hookId('o'),
      name: 'Sync',
      keeper: id('vera'),
      events: Array.from({ length: OUT_EVENTS.length }, (_, i) => `e${i}`),
    },
  ],
  ['a long event name', { id: hookId('o'), name: 'Sync', keeper: id('vera'), events: [big(33)] }],
  ['removed', { id: hookId('o'), gone: true }],
  ['no name', { id: hookId('o'), keeper: id('vera'), events: ['member.left'] }],
]

const origins = (...o: string[]) => o
const FRAMES: [string, Fields][] = [
  [
    'a public frame',
    { id: 'f1', ch: 'c1', mode: 'public_read', on: true, composer: false, origins: [], rev: 0 },
  ],
  [
    'a read link with origins',
    {
      id: 'f2',
      ch: 'c1',
      mode: 'read_link',
      on: true,
      composer: false,
      origins: origins(
        'https://b.example.org',
        'https://a.example.org',
        'HTTPS://A.EXAMPLE.ORG:443'
      ),
      rev: 3,
    },
  ],
  [
    'a read link without origins',
    { id: 'f3', ch: 'c1', mode: 'read_link', on: true, composer: false, origins: [], rev: 0 },
  ],
  [
    'a mode this version does not know',
    { id: 'f4', ch: 'c1', mode: 'members', on: true, composer: false, origins: [], rev: 0 },
  ],
  [
    'an origin with a path',
    {
      id: 'f5',
      ch: 'c1',
      mode: 'voice',
      on: false,
      composer: true,
      origins: ['https://a.example.org/x'],
      rev: 0,
    },
  ],
  [
    'a negative rev',
    { id: 'f6', ch: 'c1', mode: 'voice', on: false, composer: true, origins: [], rev: -1 },
  ],
  [
    'a fractional rev',
    { id: 'f6', ch: 'c1', mode: 'voice', on: false, composer: true, origins: [], rev: 1.5 },
  ],
  ['removed', { id: 'f7', gone: true }],
  [
    'a long id',
    { id: big(65), ch: 'c1', mode: 'voice', on: false, composer: true, origins: [], rev: 0 },
  ],
  [
    '21 origins',
    {
      id: 'f8',
      ch: 'c1',
      mode: 'public_chat',
      on: true,
      composer: true,
      origins: Array.from({ length: 21 }, (_, i) => `https://o${i}.example.org`),
      rev: 0,
    },
  ],
]

const ORIGINS = [
  'https://a.example.org',
  'https://a.example.org/',
  'HTTP://A.Example.ORG:80',
  'https://a.example.org:8443',
  'https://a.example.org/x',
  'https://a.example.org?q',
  'https://a.example.org/?',
  'https://a.example.org#h',
  'https://u:p@a.example.org',
  'ftp://a.example.org',
  'https://bücher.example',
  'https://[::1]:8080',
  'https://127.0.0.1',
  'a.example.org',
  '',
  `https://${big(300)}.org`,
]

const LINKS: unknown[] = [
  [
    { frame: 'f1', id: `r${'a'.repeat(32)}` },
    { frame: 'f2', id: `r${'b'.repeat(32)}`, key: 'c'.repeat(64) },
    { frame: 'f3', id: `r${'b'.repeat(32)}`, key: 'C'.repeat(64) },
    { frame: '', id: `r${'a'.repeat(32)}` },
    { frame: 'f4', id: 'a'.repeat(33) },
    null,
    'x',
  ],
  'not a list',
]

const src = b64u(bytesOfName('source server', 32))
const FOLLOWS: [string, Fields][] = [
  [
    'a follow',
    {
      id: hookId('w'),
      ch: ch('a'),
      src,
      sch: ch('s'),
      rn: 'News',
      cn: 'updates',
      keeper: id('vera'),
    },
  ],
  [
    'an empty room name',
    { id: hookId('w'), ch: ch('a'), src, sch: ch('s'), rn: '', cn: 'updates', keeper: id('vera') },
  ],
  [
    '97 characters',
    {
      id: hookId('w'),
      ch: ch('a'),
      src,
      sch: ch('s'),
      rn: big(97),
      cn: 'updates',
      keeper: id('vera'),
    },
  ],
  [
    'a short source',
    {
      id: hookId('w'),
      ch: ch('a'),
      src: ch('s'),
      sch: ch('s'),
      rn: 'News',
      cn: 'updates',
      keeper: id('vera'),
    },
  ],
  ['removed', { id: hookId('w'), ch: ch('a'), gone: true }],
]
const FOLLOWERS: [string, Fields][] = [
  ['a follower', { id: hookId('x'), ch: ch('a'), dn: 'Mirror' }],
  ['no name', { id: hookId('x'), ch: ch('a') }],
  ['removed', { id: hookId('x'), ch: ch('a'), gone: true }],
]
const INTAKES: Fields[] = [
  { members: true, max: 5, by: 'managers' },
  { max: 50 },
  { max: 51 },
  { max: -1 },
  { max: 2.5 },
  { by: 'owners' },
  { gone: true },
  { gone: 'yes' },
  { members: 'no' },
  {},
]
const GUESTS: Fields[] = [
  { g: '0123456789abcdef', chat_until: 5 },
  { g: '0123456789abcdef', voice_until: 5, muted_until: 6, reason: 'spam' },
  { g: '0123456789ABCDEF' },
  { g: '0123456789abcde' },
  { g: '0123456789abcdef', chat_until: -1 },
  { g: '0123456789abcdef', reason: big(301) },
  { g: '0123456789abcdef', reason: 7 },
]
const ANNOUNCEMENTS: Fields[] = [
  { on: true },
  { on: false, auto: true },
  { on: 'yes' },
  { auto: true },
  { gone: true },
  { gone: 'no', on: true },
  {},
]
const VISITORS: unknown[] = [
  null,
  'x',
  {},
  { bridges: [id('b1'), id('b1'), id('b2')], read: true, chat: true, voice: false, members: false },
  { bridges: [id('b1'), 'nope'], read: 1, members: 'no' },
  { bridges: [id('b1'), id('b2'), id('b3'), id('b4'), id('b5')], voice: true },
]

const writes = (list: [string, number, Fields][]) => list.map(([w, ts, c]) => ({ id: w, ts, c }))
const keptOf = (m: ReadonlyMap<string, Fields>) => [...m].map(([k, c]) => [k, c])

const manyHooks = writes(
  Array.from({ length: 40 }, (_, i): [string, number, Fields] => [
    `w${String(i % 7)}${i}`,
    1000 - (i % 5),
    {
      id: hookId(`n${i % 30}`),
      ch: ch(i % 2 ? 'a' : 'b'),
      name: `h${i}`,
      keeper: id('vera'),
      ...(i === 3 ? { gone: true } : {}),
    },
  ])
)
const manyFollows = writes(
  Array.from({ length: 30 }, (_, i): [string, number, Fields] => [
    `w${i}`,
    i % 4,
    { id: hookId(`f${i}`), ch: ch(i % 3 ? 'a' : 'b'), rn: 'r', cn: 'c', dn: 'd' },
  ])
)
const manyGuests = writes(
  Array.from({ length: 12 }, (_, i): [string, number, Fields] => [
    `w${i}`,
    i % 3,
    { g: `${'0'.repeat(15)}${(i % 5).toString(16)}`, chat_until: i },
  ])
)

export const registersVectors = () => ({
  v: 1,
  hooks: HOOKS.map(([name, c]) => ({ name, c, valid: validHook(c), read: hookOf(c) })),
  out_hooks: OUT_HOOKS.map(([name, c]) => ({
    name,
    c,
    valid: validOutHook(c),
    read: outHookOf(c),
  })),
  frames: FRAMES.map(([name, c]) => ({ name, c, valid: validFrame(c), read: frameOf(c) })),
  origins: ORIGINS.map(text => ({ text, origin: frameOrigin(text) })),
  links: LINKS.map(raw => ({ raw, links: frameLinksOf(raw) })),
  post_marks: [
    { hook: hookId('a'), hp: '17' },
    { hook: hookId('a'), hp: '' },
    { hook: hookId('a'), hp: big(25) },
    { hook: 'short', hp: '1' },
    { hp: '1' },
    {},
  ].map(c => ({ c, mark: postMark(c) })),
  follows: FOLLOWS.map(([name, c]) => ({ name, c, valid: validFollow(c), read: followOf(c) })),
  followers: FOLLOWERS.map(([name, c]) => ({
    name,
    c,
    valid: validFollower(c),
    read: followerOf(c),
  })),
  intakes: INTAKES.map(c => ({
    c,
    valid: validIntake(c),
    content: intakeContent({ max: 3, gone: true, members: false }, ch('a'), c),
  })),
  guests: GUESTS.map(c => ({ c, valid: validGuestMod(c), read: guestModOf(c) })),
  announcements: ANNOUNCEMENTS.map(c => ({
    c,
    valid: validAnnouncement(c),
    content: announcementContent({ auto: true, gone: false }, ch('a'), c),
  })),
  visitors: VISITORS.map(raw => ({ raw, read: parseVisitors(raw) })),
  visitor_changes: [
    { publish: id('b3') },
    { unpublish: id('b1'), read: true },
    { publish: id('b1'), chat: true, members: false },
  ].map(change => ({
    change,
    full: visitorsContent({ bridges: [id('b1'), id('b2'), id('b4'), id('b5')], x: 1 }, change),
    some: visitorsContent({ bridges: [id('b1')], read: false, x: 1 }, change),
    none: visitorsContent(null, change),
  })),
  kept: {
    writes: { hooks: manyHooks, follows: manyFollows, guests: manyGuests },
    hooks: keptOf(keptHooks(manyHooks)),
    out_hooks: keptOf(keptOutHooks(manyHooks)),
    frames: keptOf(keptFrames(manyHooks)),
    sources: keptOf(keptFollows(manyFollows, 'source', () => null)),
    destinations: keptOf(keptFollows(manyFollows, 'destination', c => (c === ch('a') ? 2.5 : 0))),
    guests: keptOf(keptGuestMods(manyGuests)),
  },
})
