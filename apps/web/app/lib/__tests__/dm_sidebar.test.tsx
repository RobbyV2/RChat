import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelSidebar } from '../../components/channel_sidebar'
import type { DmListPrefs } from '../dm_list'
import { emptyLayout } from '../nav_layout'
import { useStore } from '../store'
import type { RChatState } from '../store_types'
import type { DmSummary } from '../types'
import { me, user } from './fixtures'
import { Secret } from '../secret'

const initial = useStore.getInitialState()
const saved = { ...initial }

// A static render reads the initial state through hooks and the current one outside them.
const seed = (state: Partial<RChatState>) => {
  Object.assign(initial, state)
  useStore.setState(state)
}

afterEach(() => seed({ ...saved }))

const dm = (id: number, other: string, over: Partial<DmSummary> = {}): DmSummary => ({
  closed: false,
  seal: { forced: false, on: false },
  id,
  other: user(other),
  is_self: false,
  last_message_id: id,
  last_message_at: id,
  friend: false,
  ...over,
})

const LOADER = '<div class="h-px"></div>'
const NONE = 'No conversations match'

const sidebar = (list: Partial<DmListPrefs>, over: Partial<RChatState> = {}) => {
  const dms = [dm(1, 'alice', { is_self: true }), dm(2, 'bob'), dm(3, 'carol')]
  seed({
    token: Secret.of('tok'),
    me: me('alice'),
    view: { kind: 'dm', dmId: 1 },
    dms,
    dmsMore: true,
    dmsEdge: { query: { sort: 'recent', friends: false }, last: dms[2] },
    readsReady: true,
    layout: {
      ...emptyLayout,
      dmPinned: [1],
      dmList: { sort: 'recent', friends: false, unread: false, unreadTop: false, ...list },
    },
    ...over,
  })
  return renderToStaticMarkup(<ChannelSidebar />)
}

test('the dm list ends in a loader while more pages remain', () => {
  const html = sidebar({})
  expect(html.split(LOADER)).toHaveLength(2)
  expect(html).not.toContain(NONE)
})

test('rows past the last paged row wait while more pages remain', () => {
  const paging = sidebar({})
  expect(paging).toContain('carol')
  expect(paging).not.toContain('bob')
  const done = sidebar({}, { dmsMore: false })
  expect(done).toContain('bob')
  expect(done).not.toContain(LOADER)
})

test('unread only with the whole unread list known asks for no page', () => {
  const html = sidebar({ unread: true })
  expect(html).not.toContain(LOADER)
  expect(html).toContain(NONE)
  expect(html).toContain('Clear filters')
})

test('unread only shows the unread dms it knows, without a loader', () => {
  const html = sidebar({ unread: true }, { reads: { d3: { lastRead: 1, latest: 3 } } })
  expect(html).not.toContain(LOADER)
  expect(html).not.toContain(NONE)
  expect(html).toContain('carol')
  expect(html).toContain('data-unread-target="message"')
  expect(html).not.toContain('data-unread-target="mention"')
  expect(html).not.toContain('bob')
})

test('a known unseen mention marks a DM row and a count-only ping keeps an ordinary unread row', () => {
  const html = sidebar(
    {},
    {
      dmsMore: false,
      reads: { d2: { latest: 2, lastRead: 0 }, d3: { latest: 3, lastRead: 0 } },
      pings: {
        d2: { scope: 'd2', server: null, bulk: 3, bulkUntil: 10, ids: [] },
        d3: { scope: 'd3', server: null, bulk: 2, bulkUntil: 11, lastMention: 10, ids: [] },
      },
    }
  )
  expect(html.match(/data-unread-target="mention"/g)).toHaveLength(1)
  expect(html.match(/data-unread-target="message"/g)).toHaveLength(1)
})

test('unread only keeps paging while the unread list is cut or not loaded', () => {
  const cut = sidebar({ unread: true }, { unreadsCut: true })
  expect(cut).toContain(LOADER)
  expect(cut).not.toContain(NONE)
  expect(sidebar({ unread: true }, { readsReady: false })).toContain(LOADER)
})

test('unread only scans read marks once to find missing DMs and decide whether to page', () => {
  let visits = 0
  const reads = Object.fromEntries(
    Array.from({ length: 101 }, (_, i) => [
      `d${i + 10}`,
      {
        lastRead: 0,
        get latest() {
          visits++
          return i + 1
        },
      },
    ])
  )
  const html = sidebar({ unread: true }, { reads })
  expect(html).toContain(LOADER)
  expect(html).not.toContain(NONE)
  expect(visits).toBe(101)
})

test('unread only shows placeholders while unread dms outside the list are looked up', () => {
  const html = sidebar({ unread: true }, { reads: { d9: { lastRead: 1, latest: 9 } } })
  expect(html).toContain('data-skeleton="dms"')
  expect(html).toContain('aria-label="Loading direct messages"')
  expect(html).not.toContain(NONE)
  expect(sidebar({ unread: true }, { reads: {} })).not.toContain('data-skeleton')
  expect(sidebar({}, { reads: {} })).not.toContain('data-skeleton')
})
