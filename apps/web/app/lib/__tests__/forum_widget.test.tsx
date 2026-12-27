import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { WidgetForum, forumAppPath } from '../../widget/forum'
import type { WidgetRoom } from '../widgets'
import { forumPage } from '../p2p/bridge/forum'
import type { VisitServers } from '../p2p/bridge/visits'
import type { P2pMessage } from '../p2p/dm'

const room: WidgetRoom = {
  server: 'garden',
  channel_id: 12,
  kind: 'forum',
  name: 'Questions',
  messages: [],
  users: [],
  participate: false,
}

test('forum widget list and detail are read-only and open the correct place in the app', () => {
  for (const peer of [false, true]) {
    const place = peer
      ? { ...room, server: 'publication', channel_id: 0, room_channel: 'help' }
      : room
    const id = peer ? 'peerPost' : '42'
    const posts = [
      {
        id,
        title: 'Opening hours',
        author: 'Fern',
        last_activity_at: 123,
        reply_count: 1,
        expires_at: null,
      },
    ]
    const root = {
      id,
      author: 'Fern',
      content: 'When do we open?',
      created_at: 100,
      expires_at: null,
    }
    const render = (detail: boolean) =>
      renderToStaticMarkup(
        <WidgetForum
          room={place}
          client={{
            forum: {
              room: peer ? 'peerRoom' : null,
              posts,
              messages: detail
                ? [root, { ...root, id: 'other', content: 'Monday ||private||' }]
                : [],
              next_cursor: 'cursor',
            },
            forumPosition: detail ? { post: id } : {},
            browseForum: async () => {},
          }}
        />
      )
    const list = render(false)
    const detail = render(true)
    for (const html of [list, detail]) {
      expect(html).toContain('Open in app')
      expect(html).toContain('Opening hours')
      expect(html).not.toContain('textarea')
      expect(html).not.toContain('Voice room')
      expect(html).not.toContain('private')
    }
    expect(list).toContain('Older posts')
    expect(list).not.toContain('When do we open?')
    expect(detail).toContain('When do we open?')
    expect(detail).toContain('Monday')
    expect(detail).toContain('More replies')
    expect(list).toContain(peer ? '/p/#/peerRoom/help/' : '/s/garden/12/')
    expect(detail).toContain(peer ? '/p/#/peerRoom/help/t/peerPost/' : '/s/garden/12/t/42/')
  }
  expect(forumAppPath(room, null, '0')).toBeNull()
  expect(forumAppPath(room, null, '42?private')).toBeNull()
  expect(forumAppPath({ ...room, room_channel: 'help' }, 'bad?room', 'post')).toBeNull()
})

test('a forum bridge pages tied openings, including an older post with a new reply exactly once', async () => {
  const posts = Array.from({ length: 42 }, (_, i) => ({
    id: 'post' + String(i).padStart(2, '0'),
    sender: 'member',
    ts: 1000,
    sortKey: String(i),
    forum: { post: { state: { title: 'Title ' + i } } },
  })) as unknown as P2pMessage[]
  posts[0].lastReply = 3000
  posts[1].removed = true
  posts[2].unreadable = true
  const servers = {
    nameOf: () => 'Fern',
    loadChannel: async () => ({ messages: posts, more: false }),
    views: { listThreads: async () => [{ root: posts[0] }] },
  } as unknown as VisitServers
  const first = await forumPage(servers, 'room', 'forum')
  const second = await forumPage(
    servers,
    'room',
    'forum',
    undefined,
    first?.next_cursor ?? undefined
  )
  expect(first?.posts).toHaveLength(20)
  expect(first?.posts[0].id).toBe(posts[0].id)
  expect(second?.posts).toHaveLength(20)
  expect(second?.next_cursor).toBeNull()
  const ids = new Set([...(first?.posts ?? []), ...(second?.posts ?? [])].map(p => p.id))
  expect(ids.size).toBe(40)
  expect(ids.has(posts[1].id)).toBe(false)
  expect(ids.has(posts[2].id)).toBe(false)
})

test('forum frame reply pages keep a single opening, continue at the raw boundary, and omit hidden replies', async () => {
  const root = {
    id: 'root',
    sender: 'member',
    ts: 1000,
    body: 'Question',
    forum: { post: { state: { title: 'Hours?' } } },
  }
  const rows = Array.from({ length: 23 }, (_, i) => ({
    id: 'answer' + i,
    sender: 'member',
    body: 'Reply ' + i,
    ts: 2000 + i,
    sortKey: String(i).padStart(3, '0'),
    thread: i === 5 ? 'other' : 'root',
    removed: i === 3,
    unreadable: i === 4,
    forum: { votes: { mine: 1 } },
  }))
  const servers = {
    nameOf: () => 'Fern',
    loadThread: async (_room: string, _post: string, opts: { before?: string; limit: number }) => {
      const older = rows.filter(r => !opts.before || r.sortKey < opts.before)
      return {
        ch: 'forum',
        root,
        messages: older.slice(-opts.limit),
        more: older.length > opts.limit,
      }
    },
  } as unknown as VisitServers
  const newest = await forumPage(servers, 'room', 'forum', 'root')
  expect(newest?.next_cursor).toBe('003')
  expect(newest?.messages[0].id).toBe('root')
  expect(newest?.messages[1].id).toBe('answer6')
  expect(JSON.stringify(newest)).not.toContain('mine')
  const older = await forumPage(servers, 'room', 'forum', 'root', newest?.next_cursor ?? undefined)
  expect(older?.messages.map(m => m.id)).toEqual(['root', 'answer0', 'answer1', 'answer2'])
  expect(older?.next_cursor).toBeNull()
  expect(await forumPage(servers, 'room', 'other', 'root')).toBeNull()
})
