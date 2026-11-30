import { describe, expect, test } from 'bun:test'
import {
  cardLabel,
  findMessageLinks,
  findPlaceLinks,
  messageLinkUrl,
  parseMessageLink,
  parsePlaceLink,
  placeLinkPath,
  placeShareUrl,
  privatePeerPath,
  type PlaceTarget,
} from '../message_links'

const at = (
  over: Partial<{ channel_id: number | null; dm_id: number | null; thread_root_id: number | null }>
) => ({
  id: 90,
  channel_id: null,
  dm_id: null,
  thread_root_id: null,
  ...over,
})

const origin = 'https://chat.example'

describe('messageLinkUrl', () => {
  test('channel, thread and DM links', () => {
    expect(messageLinkUrl(at({ channel_id: 4 }), 'my server', origin)).toBe(
      'https://chat.example/s/my%20server/4/90/'
    )
    expect(messageLinkUrl(at({ channel_id: 4, thread_root_id: 88 }), 'rchat', origin)).toBe(
      'https://chat.example/s/rchat/4/t/88/90/'
    )
    expect(messageLinkUrl(at({ dm_id: 3 }), null, origin)).toBe('https://chat.example/dm/3/90/')
    const reply = { kind: 'message', place: { kind: 'dm', dmId: 3 }, thread: 85, id: 90 } as const
    const replyLink = messageLinkUrl(at({ dm_id: 3, thread_root_id: 85 }), null, origin)
    expect(replyLink).toBe(origin + '/dm/3/t/85/90/')
    expect(parseMessageLink(replyLink!, [origin])).toEqual(reply)
  })

  test('no link without a known place', () => {
    expect(messageLinkUrl(at({ channel_id: 4 }), null, origin)).toBeNull()
    expect(messageLinkUrl(at({}), 'rchat', origin)).toBeNull()
  })
})

describe('parseMessageLink', () => {
  const local = [origin, 'http://localhost:3000']

  test('links on this instance parse', () => {
    expect(parseMessageLink('https://chat.example/s/rchat/4/t/88/90', local)).toEqual({
      kind: 'message',
      place: { kind: 'channel', server: 'rchat', channelId: 4 },
      thread: 88,
      id: 90,
    })
    expect(parseMessageLink('http://localhost:3000/dm/3/91/', local)?.id).toBe(91)
  })

  test('other instances, credentials and other pages do not', () => {
    for (const href of [
      'https://other.example/s/rchat/4/90/',
      'https://chat.example/@alice@other.example/dm/3/90/',
      'https://chat.example/@other.example/s/rchat/4/90/',
      'https://u:p@chat.example/s/rchat/4/90/',
      'https://chat.example/s/rchat/4/',
      'https://chat.example/invite/rchat/',
      'javascript:alert(1)',
      '/s/rchat/4/90/',
      'not a url',
    ])
      expect(parseMessageLink(href, local)).toBeNull()
  })
})

describe('findMessageLinks', () => {
  test('skips code, dedupes and caps', () => {
    const text = [
      'see https://chat.example/s/rchat/4/90/.',
      'again https://chat.example/s/rchat/4/90',
      '`https://chat.example/dm/3/91/`',
      '```',
      'https://chat.example/dm/3/92/',
      '```',
      'https://chat.example/dm/3/93/ https://chat.example/dm/3/94/ https://chat.example/dm/3/95/',
    ].join('\n')
    expect(findMessageLinks(text, [origin]).map(l => l.id)).toEqual([90, 93, 94])
  })
})

describe('cardLabel', () => {
  const base = { kind: 'user', forwarded: false, content: 'hi', has_media: false }
  test('pin notices, calls and empty forwards get a label instead of a snippet', () => {
    expect(cardLabel({ ...base, kind: 'pin', content: '' })).toEqual({
      label: 'pin',
      text: 'Pinned a message',
    })
    expect(cardLabel({ ...base, kind: 'call', content: '' })).toEqual({
      label: 'call',
      text: 'Call',
    })
    expect(cardLabel({ ...base, forwarded: true, content: '' })).toEqual({
      label: 'forward',
      text: 'Forwarded message',
    })
  })

  test('messages with text or an attachment keep their snippet', () => {
    expect(cardLabel(base)).toEqual({ label: null, forwarded: false })
    expect(cardLabel({ ...base, forwarded: true })).toEqual({ label: null, forwarded: true })
    expect(cardLabel({ ...base, forwarded: true, content: '', has_media: true })).toEqual({
      label: null,
      forwarded: true,
    })
  })
})

describe('place links', () => {
  const root = 'https://chat.example'
  const read = (path: string) => parsePlaceLink(root + path, [root])
  const room = 'A'.repeat(43)
  const event = 'B'.repeat(42) + 'A'

  test('a server, channel, thread and DM have shareable paths', () => {
    for (const [path, target] of [
      ['/s/club/', { kind: 'server', server: 'club' }],
      ['/s/club/2/', { kind: 'channel', server: 'club', channelId: 2 }],
      [
        '/s/club/2/t/6/',
        { kind: 'thread', place: { kind: 'channel', server: 'club', channelId: 2 }, root: 6 },
      ],
      ['/dm/4/', { kind: 'dm', dmId: 4 }],
      [
        '/s/club/2/t/6/9/',
        {
          kind: 'message',
          place: { kind: 'channel', server: 'club', channelId: 2 },
          thread: 6,
          id: 9,
        },
      ],
    ] as const) {
      expect(read(path)).toEqual(target)
      expect(placeLinkPath(target)).toBe(path)
    }
  })

  test('a peer place carries opaque ids, including a direct conversation event', () => {
    for (const [ch, ev, suffix] of [
      [null, null, ''],
      ['chan-1', null, 'chan-1/'],
      ['chan-1', event, `chan-1/${event}/`],
      [null, event, `@dm/${event}/`],
      ['@dm', event, `%40dm/${event}/`],
    ] as const) {
      const target = { kind: 'peer', room, ch, event: ev } as const
      const path = `/p/${room}/${suffix}`
      expect(placeLinkPath(target)).toBe(path)
      expect(read(path)).toEqual(target)
    }
    expect(read('/p/label/a/')).toBeNull()
    expect(read(`/p/${room}/a/short/`)).toBeNull()
  })

  test('the account, origin, id bounds and ten visible links limit what is resolved', () => {
    expect(read('/@alice@elsewhere/s/private/')).toBeNull()
    expect(parsePlaceLink('https://elsewhere/s/private/', [root])).toBeNull()
    expect(read('/s/club/9007199254740992/')).toBeNull()
    expect(read('/s/club/0/')).toBeNull()
    expect(read('/s/club/2/t/0/')).toBeNull()
    expect(read('/admin/')).toBeNull()
    const urls = Array.from({ length: 12 }, (_, i) => root + '/s/club/' + (i + 1) + '/')
    expect(
      findPlaceLinks(['`' + root + '/s/secret/`', ...urls].join(' '), [root]).map(l => l.href)
    ).toEqual(urls.slice(0, 10))
  })
})

test('copied peer room, channel and event travel in the private fragment across sign-in', () => {
  const room = 'A'.repeat(43),
    event = 'B'.repeat(42) + 'A'
  const target = { kind: 'peer' as const, room, ch: 'meeting room', event }
  const href = placeShareUrl(origin, target)
  const url = new URL(href)
  expect(url.pathname).toBe('/p/')
  expect(url.search).toBe('')
  expect(parsePlaceLink(href, [origin])).toEqual(target)
  expect(privatePeerPath('/@jo@chat.example' + placeLinkPath(target))).toBe(
    '/@jo@chat.example' + url.pathname + url.hash
  )
  expect(privatePeerPath('/s/project/3/')).toBeNull()
})

test('thread links address the root in their specific conversation', () => {
  const root = 'A'.repeat(43)
  const room = 'B'.repeat(42) + 'A'
  const destinations: [PlaceTarget, string][] = [
    [{ kind: 'thread', place: { kind: 'dm', dmId: 11 }, root: 19 }, '/dm/11/t/19/'],
    [
      { kind: 'peer', room, ch: 'talk', event: root, thread: true },
      '/p/#/' + room + '/talk/t/' + root + '/',
    ],
    [
      { kind: 'peer', room, ch: null, event: root, thread: true },
      '/p/#/' + room + '/@dm/t/' + root + '/',
    ],
    [{ kind: 'peer', room, ch: '@dm', event: root }, '/p/#/' + room + '/%40dm/' + root + '/'],
  ]
  for (const [destination, suffix] of destinations) {
    const link = placeShareUrl(origin, destination)
    expect(link).toBe(origin + suffix)
    expect(parsePlaceLink(link, [origin])).toEqual(destination)
  }
})
