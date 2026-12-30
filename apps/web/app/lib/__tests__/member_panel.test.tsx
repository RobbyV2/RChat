import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { MemberSearchSection } from '../../components/member_search_section'
import MemberSidebar from '../../components/member_sidebar'
import {
  MEMBER_HEIGHT,
  MEMBER_OVERSCAN,
  memberLines,
  memberOffsets,
  memberViewport,
} from '../../components/member_window'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import { fromLive, type Pages } from '../load'
import { personCalled } from '../names'
import { PANE_BOUNDS } from '../pane_widths'
import { shownUser } from '../people'
import { featureAt, isUnsupported } from '../place/feature'
import { constant } from '../place/live'
import { memberSearch, type SearchRow } from '../place/member_search'
import type { MemberItem } from '../place/members'
import { PlaceProvider } from '../place/react'
import { time } from '../platform/time'
import { visibleRange } from '../window'
import { me, member, paged, serverDetail, summary } from './fixtures'
import { contractWorld } from './helpers/place_contract'

const longName = 'Harbor'.repeat(14)

function sidebar({ streamer = false, visitor = false, hidden = false } = {}) {
  const { ann, server } = contractWorld('hostedServer')
  const { store } = ann.account
  store.setState({
    streamer,
    me: visitor ? null : me('ann', { servers: [summary(server)] }),
    servers: {
      [server]: serverDetail(server, {
        members_visible: !hidden,
        member_count: 1,
        online_count: 1,
      }),
    },
    members: {
      [server]: paged([
        member('bob', { display_name: longName, is_creator: true, is_admin: true, online: true }),
      ]),
    },
  })
  Object.assign(store.getInitialState(), store.getState())
  const render = (search: boolean) =>
    renderToStaticMarkup(
      <AccountProvider session={ann.account}>
        <P2pProvider identity={ann.app}>
          <PlaceProvider place={ann.place}>
            {search ? <MemberSearchSection place={ann.place} /> : <MemberSidebar />}
          </PlaceProvider>
        </P2pProvider>
      </AccountProvider>
    )
  return { list: render(false), search: render(true) }
}

test('a long hosted name keeps a profile action, the group heading and both role labels', () => {
  const { list, search } = sidebar()
  expect(list).toContain('<h2')
  expect(list).toContain('data-member-group="hon"')
  expect(list).toContain('aria-haspopup="dialog"')
  expect(list).toContain(`aria-label="View profile for ${longName} (bob)"`)
  expect(list).toContain('aria-label="Creator"')
  expect(list).toContain('aria-label="Admin"')
  expect(list).toContain('data-long-press')
  expect(list.match(/overflow-y-auto/g)).toHaveLength(1)
  expect(search).toContain('role="search"')
  expect(search).toContain('aria-label="Member directory"')
})

test('streamer mode masks the profile action and its tooltip', () => {
  const { list } = sidebar({ streamer: true })
  expect(list).toContain('aria-label="View profile for member"')
  expect(list).not.toContain(`data-tooltip="${longName}`)
  expect(list).not.toContain(`aria-label="View profile for ${longName}`)
})

test('a visitor gets no member menu or search controls and a hidden list discloses no rows', () => {
  const { list, search } = sidebar({ visitor: true })
  expect(list).toContain('data-member="bob"')
  expect(list).not.toContain('data-long-press')
  expect(search).toBe('')
  const denied = sidebar({ visitor: true, hidden: true }).list
  expect(denied).toContain('data-members-hidden')
  expect(denied).not.toContain('data-member="bob"')
  expect(denied).not.toContain(longName)
  expect(denied).not.toContain('data-member-group')
})

test('the search table shows the loaded count, public handle and existing action menu', () => {
  const { ann, server } = contractWorld('hostedServer')
  const { store } = ann.account
  store.setState({ me: me('ann', { servers: [summary(server)] }) })
  Object.assign(store.getInitialState(), store.getState())
  const here = featureAt(memberSearch, ann.place)
  if (isUnsupported(here)) throw new Error(here.line)
  const user = shownUser(member('bob', { display_name: longName }), null)
  const row: SearchRow = {
    who: 'bob',
    name: personCalled(longName, 'bob'),
    face: { kind: 'account', user },
    color: null,
    invited: null,
    owner: false,
    creator: false,
    admin: true,
    facts: null,
    invitedBy: null,
    createdAt: null,
    joinedAt: null,
  }
  const page = constant<Pages<SearchRow>>({
    items: [row],
    loadingMore: false,
    refusal: null,
    more: null,
  })
  const ready = fromLive<Pages<SearchRow>, Pages<SearchRow>>(time(), page, (items, make) =>
    make.ready(items)
  )
  here.search = () => ({ ...ready, refresh() {}, retry() {}, change() {} })
  const html = renderToStaticMarkup(
    <AccountProvider session={ann.account}>
      <P2pProvider identity={ann.app}>
        <MemberSearchSection place={ann.place} />
      </P2pProvider>
    </AccountProvider>
  )
  expect(html).toContain('Showing 1 member')
  expect(html).toContain('aria-label="Member actions"')
  expect(html).toContain('data-member-row="bob"')
  expect(html.replace(/<[^>]+>/g, '')).toContain('@bob')
  expect(html).not.toContain('Reset search')
})

test('virtual offsets follow scaled member heights and keep the paging sentinel one pixel', () => {
  const user = member('bob', { display_name: longName })
  const item = (key: string, chip: string | null, note: string | null): MemberItem => ({
    key,
    kind: 'member',
    entry: {
      who: 'bob',
      name: longName,
      face: { kind: 'account', user: shownUser(user, null) },
      online: true,
      dot: false,
      own: false,
      faded: false,
      tags: [],
      look: {},
      timeout: null,
      shield: null,
      chip,
      note,
      opens: { kind: 'profile', user, server: 'harbor' },
      menu: null,
    },
  })
  const group: MemberItem[] = [
    { kind: 'head', key: 'h', label: longName, count: null, dot: null },
    item('a', null, null),
    item('b', 'id', null),
    item('c', null, 'Waiting'),
    item('d', 'id', 'Waiting'),
    { kind: 'more', key: 'more', load: () => {} },
  ]
  expect(
    group.flatMap(i => (i.kind === 'member' ? [MEMBER_HEIGHT[memberLines(i.entry)]] : []))
  ).toEqual(['h-10', 'h-14', 'h-14', 'h-18'])
  for (const zoom of [1, 1.25, 2]) {
    const offsets = memberOffsets(group, 16 * zoom)
    expect(offsets).toEqual([
      0,
      40 * zoom,
      80 * zoom,
      136 * zoom,
      192 * zoom,
      264 * zoom,
      264 * zoom + 1,
    ])
    const pages = memberOffsets(Array.from({ length: 100 }, () => group).flat(), 16 * zoom)
    const last = visibleRange(pages, 99 * (264 * zoom + 1), 264 * zoom + 1, 0)
    expect(last.start).toBe(594)
    expect(last.end).toBe(600)
    expect(last.after).toBe(0)
  }
})

test('the responsive pane leaves room for a truncated identity at phone and desktop sizes', () => {
  const { list } = sidebar()
  expect(list).toContain('w-60 max-w-full min-w-0')
  expect(list).toContain('lg:w-pane-members')
  expect(list).toContain('@container/member')
  expect(list).toContain('truncate text-sm')
  // Source fixture for the compact row. The avatar and action are fixed,
  // the outer and inner insets and the two gaps follow the type scale.
  for (const width of [320, 360, 768, 1280]) {
    for (const rem of [16, 32]) {
      const pane = width < 1024 ? Math.min(width, 15 * rem) : PANE_BOUNDS.members.min
      const inner = pane - 2 * (0.5 + 0.375 + 0.25) * rem - 28 - 14
      expect(inner).toBeGreaterThanOrEqual(2 * rem)
    }
  }
})

test('a smooth scroll reuses the member window while retaining room on either edge', () => {
  let port = { top: 0, height: 800 }
  let changes = 0
  for (let step = 1; step <= 240; step++) {
    const top = Math.min(step, 240 - step) * 12.5
    const next = memberViewport(port, top, 800)
    if (next !== port) changes++
    expect(Math.abs(next.top - top)).toBeLessThan(MEMBER_OVERSCAN / 2)
    port = next
  }
  expect(changes).toBeLessThan(20)
  expect(memberViewport(port, 12, 1200)).toEqual({ top: 12, height: 1200 })
  expect(memberViewport(port, 9000, 800)).toEqual({ top: 9000, height: 800 })
})
