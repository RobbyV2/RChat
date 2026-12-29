import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelSidebar, DmBlock } from '../../components/channel_sidebar'
import { ServerHeader } from '../../components/server_header'
import { AccountProvider } from '../client/react'
import { navigationListLook } from '../layout'
import { serverCalled } from '../names'
import { emptyLayout } from '../nav_layout'
import { PANE_BOUNDS } from '../pane_widths'
import type { PlaceHead } from '../place/channels'
import { dmWith, user } from './fixtures'
import { controlHasTip } from './helpers/control_markup'
import { testAccount } from './test_account'

const display = 'A very long community name with no room left for its controls'
const head: PlaceHead = {
  name: serverCalled(display),
  glyph: { kind: 'hosted', server: 'club', displayName: display },
  logo: false,
  banner: '#ffe8a3',
  nameColor: '#332d41',
  peer: false,
  stored: true,
  line: null,
  canInvite: true,
  canSet: true,
  createdAt: null,
  members: 12,
}

const header = (over: Partial<PlaceHead> = {}, preview = false, streamer = false) => {
  const account = testAccount('reader')
  Object.assign(account.store.getInitialState(), { streamer })
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <ServerHeader
        head={{ ...head, ...over }}
        onMenu={() => {}}
        onSettings={() => {}}
        onInvite={() => {}}
        preview={preview}
      />
    </AccountProvider>
  )
}

test('the server title opens a menu, with the full name available only outside streamer mode', () => {
  const html = header()
  expect(html).toMatch(/<h2[^>]*><button[^>]*aria-haspopup="menu"/)
  expect(html).toContain('data-tooltip="Server menu"')
  expect(html).toContain('data-long-press=""')
  expect(html).toContain('data-tooltip="' + display + '"')
  expect(html).toContain('data-tip-overflow=""')
  expect(html).toContain('color:#332d41')
  expect(html).toContain('--color-on-surface-variant:#000000')
  expect(controlHasTip(html, 'Invite people')).toBe(true)
  expect(controlHasTip(html, 'Server settings')).toBe(true)
  const hidden = header({}, false, true)
  expect(hidden).toContain('data-tooltip="Server menu"')
  expect(hidden).not.toContain('data-tooltip="' + display + '"')
  expect(hidden).not.toContain('data-tip-name')
})

test('a room keeps its peer status visible and the color preview has no interactive controls', () => {
  const room = { peer: true, glyph: undefined, line: '2 of 12 online', banner: '#262a33' }
  const html = header(room)
  expect(html).toContain('data-tooltip="Room menu"')
  expect(html).toContain('--color-tertiary:#ffffff')
  expect(html).toContain('P2P')
  expect(html).toContain('2 of 12 online')
  const preview = header(room, true)
  expect(preview).toContain('P2P')
  expect(preview).not.toMatch(/<button|aria-haspopup|data-long-press|data-tip-name/)
})

test('the title and actions can wrap independently at narrow pane widths and double text size', () => {
  const html = header()
  expect(html).toMatch(/flex-wrap[^>]*><h2/)
  expect(html).toMatch(/flex-wrap[^>]*><span[^>]*data-server-name/)
  expect(html).toContain('aspect-square w-8 max-w-1/4')
  expect(html).toContain('min-w-0 grow basis-12')
  const basis = Number(/<h2[^>]*basis-(\d+)/.exec(html)?.[1]) / 4
  const arrow = Number(/<svg[^>]*width="(\d+)"[^>]*lucide-chevron-down/.exec(html)?.[1])
  for (const control of html.match(/<button[^>]*>/g) ?? []) expect(control).toContain('app-target')
  for (const viewport of [320, 360, 768, 1280]) {
    for (const rem of [16, 32]) {
      // The drawer shares the viewport with the rail. On desktop take the
      // narrowest resizable pane. Allow for both insets and the two icon gaps.
      const pane =
        viewport < 768 ? Math.min(15 * rem, viewport - 4.5 * rem) : PANE_BOUNDS.channels.min
      const inner = pane - rem
      const title = Math.min(inner, basis * rem) - rem
      expect(title * 0.75 - arrow - rem / 2).toBeGreaterThanOrEqual(rem)
      expect(inner).toBeGreaterThanOrEqual(2 * Math.max(44, 2 * rem) + rem / 8)
    }
  }
})

test('a pinned open DM and an unread DM keep distinct states, order and drag handles', () => {
  const account = testAccount('reader')
  account.store.setState({
    view: { kind: 'dm', dmId: 1 },
    dms: [
      dmWith(1, user('alice')),
      dmWith(2, user('bob'), { last_message_id: 3 }),
      dmWith(3, user('carol')),
      dmWith(4, user('dave')),
    ],
    layout: { ...emptyLayout, dmPinned: [1, 3] },
    reads: { d2: { lastRead: 1, latest: 3 } },
    readsReady: true,
    dmsMore: false,
  })
  Object.assign(account.store.getInitialState(), account.store.getState())
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <ChannelSidebar />
    </AccountProvider>
  )
  expect(html).toContain('<aside aria-label="Direct messages"')
  const [pins, recent] = html.split('data-drop-zone="recent"')
  for (const group of [pins, recent]) {
    expect(group).toContain(navigationListLook('none'))
    expect(group.match(/<button[^>]*data-dm="\d+"[^>]*app-target/g)).toHaveLength(2)
  }
  expect(pins).toContain('aria-label="Pinned conversations"')
  expect(pins).toContain('data-drop-zone="pinned"')
  expect(pins).toMatch(/<h2[^>]*>.*Pinned.*<\/h2>/)
  expect(pins).toMatch(/<button[^>]*data-dm="1"[^>]*aria-current="page"/)
  expect(pins).toContain('data-drag-key="1"')
  expect(pins).not.toContain('data-dm="2"')
  expect(recent).toMatch(/<button[^>]*data-dm="2"[^>]*data-unread-target="message"/)
  expect(recent).toMatch(/<span title="Unread"[^>]*class="ml-auto /)
  expect(recent).toContain('data-drag-key="2"')
  expect(recent).not.toContain('aria-current="page"')
  expect(controlHasTip(html, 'New direct message')).toBe(true)
  expect(controlHasTip(html, 'Sort and filter')).toBe(true)
})

test('a grouped account shares the parent scroll area and hides its name tooltip while streaming', () => {
  const account = testAccount('reader')
  const label = 'reader · Long instance name'
  Object.assign(account.store.getInitialState(), { streamer: true })
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <DmBlock dmId={-1} accounts={[account]} label={label} peers={[]} />
    </AccountProvider>
  )
  expect(html).toMatch(/<button[^>]*data-tooltip="Hide conversations"[^>]*aria-expanded="true"/)
  expect(html).toContain('data-contained-drop=""')
  expect(html).not.toContain('overflow-y-auto')
  expect(html).not.toContain('data-tooltip="' + label + '"')
  expect(html.match(/aria-label="New direct message"/g)).toHaveLength(1)
})
