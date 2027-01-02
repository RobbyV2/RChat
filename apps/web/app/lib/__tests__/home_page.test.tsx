import { shownPeer } from './shown_peer'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AppRouterContext } from 'next/dist/shared/lib/app-router-context.shared-runtime'
import type { AppRouterInstance } from 'next/dist/shared/lib/app-router-context.shared-runtime'
import { useStore } from '../store'
import { home, installPrimaryAccount } from './home_instance'
import { emptyLayout } from '../nav_layout'
import { loadHome, noteVisit, parseSummary, unreadSummaryKey, useHome } from '../home_store'
import { registerPalette, usePalette } from '../palette'
import { HomePage } from '../../components/home'

import type { Contact } from '../p2p/contacts'
import type { Channel, DmSummary } from '../types'
import { me, memoryStorage, serverDetail, summary, textChannel, user } from './fixtures'
import { peerServerView } from './peer_fixture'
import { Secret } from '../secret'
import { writeJson } from '../api/masks'

const st = () => useStore.getState()
const storage = new Map<string, string>()
let pushed: string[] = []
let fetched: string[] = []
const realFetch = globalThis.fetch
const g = globalThis as { window?: unknown; document?: unknown }
const real = { window: g.window, document: g.document }
const loc = { pathname: '/', href: 'http://x/', origin: 'http://x', protocol: 'http:' }
const dm = (id: number, other: string, is_self = false): DmSummary => ({
  id,
  other: user(other),
  is_self,
  closed: false,
  friend: false,
  last_message_at: null,
  last_message_id: null,
  seal: { forced: false, on: false },
})

const router = {
  push: () => {},
  replace: () => {},
  back: () => {},
  forward: () => {},
  refresh: () => {},
  prefetch: () => {},
} as unknown as AppRouterInstance

// Server rendering reads each store's initial state, so the test state goes there.
const initial = useStore.getInitialState()
const saved = { ...initial }
const paletteInitial = usePalette.getInitialState()
const homeInitial = useHome.getInitialState()
const homeSaved = { ...homeInitial }
const p2pInitial = () => shownPeer().useP2p.getInitialState()
const p2pSaved = { ...p2pInitial() }
const contact = (ik: string, state: Contact['state'] = 'mutual') =>
  ({
    ik,
    name: ik,
    petname: null,
    profile: null,
    certs: [],
    revocations: [],
    state,
    ignored: false,
    intros: [],
    verified: false,
    verifiedAt: null,
    added: 1,
  }) as unknown as Contact

const render = () => {
  Object.assign(initial, useStore.getState())
  Object.assign(paletteInitial, usePalette.getState())
  Object.assign(homeInitial, useHome.getState())
  return renderToStaticMarkup(
    <AppRouterContext.Provider value={router}>
      <HomePage onMenu={() => {}} />
    </AppRouterContext.Provider>
  )
}

beforeEach(() => {
  storage.clear()
  pushed = []
  fetched = []
  loc.pathname = '/'
  globalThis.fetch = (async (input: string | URL | Request) => {
    fetched.push(String(input))
    return new Response(writeJson([]), { status: 200 })
  }) as typeof fetch
  Object.assign(globalThis, {
    localStorage: {
      getItem: (k: string) => storage.get(k) ?? null,
      setItem: (k: string, v: string) => void storage.set(k, v),
      removeItem: (k: string) => void storage.delete(k),
    },
  })
  g.window = {
    location: loc,
    history: {
      state: null,
      pushState: (_: unknown, __: string, path: string) => {
        pushed.push(path)
        loc.pathname = path
      },
      replaceState: (_: unknown, __: string, path: string) => {
        loc.pathname = path
      },
    },
  }
  g.document = { cookie: '' }
  installPrimaryAccount('alice')
  useStore.setState({
    token: Secret.of('tok'),
    me: me('alice', { display_name: 'Alice A' }),
    guest: false,
    streamer: false,
    view: null,
    home: false,
    servers: {},
    reads: {},
    readsReady: false,
    pings: {},
    groupPings: {},
    dms: [dm(1, 'alice', true), dm(2, 'bob')],
    dmsMore: false,
    layout: { ...emptyLayout, dmPinned: [2] },
  })
  loadHome('alice')
})

afterEach(() => {
  home.ws.stop()
  globalThis.fetch = realFetch
  Object.assign(globalThis, { localStorage: memoryStorage })
  g.window = real.window
  g.document = real.document
  registerPalette(null)
  Object.assign(initial, saved)
  Object.assign(paletteInitial, { open: null })
  Object.assign(homeInitial, homeSaved)
  Object.assign(p2pInitial(), p2pSaved)
  useStore.setState({ token: null, view: null, home: false })
  loadHome(null)
})

describe('going home', () => {
  test('the root address shows Home instead of opening a server', async () => {
    await st().syncFromUrl('replace')
    expect(st().home).toBe(true)
    expect(st().view).toBe(null)
    expect(fetched.some(u => u.includes('/api/servers/'))).toBe(false)
  })

  test('the Home button leaves the open view and pushes the root address', () => {
    loc.pathname = '/dm/2/'
    useStore.setState({ view: { kind: 'dm', dmId: 2 }, home: false })
    st().goHome()
    expect(st().view).toBe(null)
    expect(st().home).toBe(true)
    expect(pushed).toEqual(['/'])
  })

  test('Browse servers opens a searchable page from Home and Back returns to Home', () => {
    useStore.setState({
      me: me('alice', {
        servers: [
          {
            name: 'club',
            display_name: 'Tea club',
            description: 'Meet on Saturdays',
            creator: null,
            is_admin: false,
            banner_color: '#227744',
            icon_image: null,
            icon_kind: 'letter',
            name_color: null,
            profiles_mode: 'all',
            timed_out_remaining: null,
            timed_out_until: null,
          },
        ],
      }),
      serverBrowser: false,
      home: true,
    })
    expect(render()).toContain('Browse servers')
    st().goHome('servers')
    const html = render()
    expect(html).toContain('aria-label="Search joined servers"')
    expect(html).toContain('data-server-card')
    expect(html).toContain('Tea club')
    expect(html).toContain('Meet on Saturdays')
    expect(html).toContain('#227744')
    expect(html).not.toContain('Quick actions')
    st().goHome()
    expect(render()).not.toContain('aria-label="Server browser"')
  })
})

describe('recent visits', () => {
  test('visits are stored per account with the names seen, previews are not', () => {
    useStore.setState({
      me: me('alice', {
        servers: [
          {
            name: 's',
            display_name: 'Space',
            creator: null,
            is_admin: false,
            banner_color: null,
            icon_image: null,
            icon_kind: 'identicon' as const,
            name_color: null,
            profiles_mode: 'all' as const,
            timed_out_remaining: null,
            timed_out_until: null,
          },
        ],
      }),
      servers: {
        s: serverDetail('s', { channels: [{ id: 1, name: 'general', kind: 'text' } as Channel] }),
        p: serverDetail('p'),
      },
      view: { kind: 'channel', server: 's', channelId: 1 },
    })
    noteVisit(st(), 10)
    useStore.setState({ view: { kind: 'channel', server: 'p', channelId: 1 } })
    noteVisit(st(), 11)
    const saved = JSON.parse(storage.get('rchat_home:alice') ?? 'null') as {
      recents: unknown[]
    }
    expect(saved.recents).toEqual([
      {
        kind: 'channel',
        server: 's',
        channelId: 1,
        channel: 'general',
        serverName: 'Space',
        at: 10,
      },
    ])
    expect(useHome.getState().prefs.recents).toHaveLength(1)
  })
})

describe('unread summary', () => {
  test('scans a channel list only as far as needed and follows replacements', () => {
    let visits = 0
    const channels = Array.from({ length: 100 }, (_, i) => ({
      ...textChannel(i + 1),
      get id() {
        visits++
        return i + 1
      },
    }))
    const reads = Object.fromEntries(
      channels.map((_, i) => [`c${i + 1}`, { lastRead: 0, latest: 1, server: 'a' }])
    )
    const state = {
      ...st(),
      me: me('alice', { servers: [summary('a')] }),
      servers: { a: serverDetail('a', { channels }) },
      reads,
    }
    const count = (s: ReturnType<typeof st>) =>
      parseSummary(unreadSummaryKey(s)).servers[0]?.channels
    expect(count({ ...state, reads: { c2: reads.c2, c1: reads.c1 } })).toBe(2)
    expect(visits).toBeLessThan(10)
    expect(count(state)).toBe(100)
    expect(visits).toBeLessThanOrEqual(channels.length * 2)
    visits = 0
    expect(count({ ...state, reads: { ...reads, c1: { ...reads.c1, lastRead: 1 } } })).toBe(99)
    expect(visits).toBeLessThan(10)
    const changed = serverDetail('a', { channels: [textChannel(2), textChannel(3)] })
    expect(count({ ...state, servers: { a: changed } })).toBe(2)
    expect(count({ ...state, servers: {} })).toBe(100)
  })

  test('lists servers with unread channels or pings and the DMs', () => {
    useStore.setState({
      me: me('alice', {
        servers: [
          {
            name: 'a',
            display_name: 'A',
            creator: null,
            is_admin: false,
            banner_color: null,
            icon_image: null,
            icon_kind: 'identicon' as const,
            name_color: null,
            profiles_mode: 'all' as const,
            timed_out_remaining: null,
            timed_out_until: null,
          },
          {
            name: 'b',
            display_name: 'B',
            creator: null,
            is_admin: false,
            banner_color: null,
            icon_image: null,
            icon_kind: 'identicon' as const,
            name_color: null,
            profiles_mode: 'all' as const,
            timed_out_remaining: null,
            timed_out_until: null,
          },
          {
            name: 'c',
            display_name: 'C',
            creator: null,
            is_admin: false,
            banner_color: null,
            icon_image: null,
            icon_kind: 'identicon' as const,
            name_color: null,
            profiles_mode: 'all' as const,
            timed_out_remaining: null,
            timed_out_until: null,
          },
        ],
      }),
      reads: {
        c1: { lastRead: 1, latest: 2, server: 'a' },
        c2: { lastRead: 1, latest: 5, server: 'a' },
        c3: { lastRead: 5, latest: 5, server: 'b' },
        c4: { lastRead: 1, latest: 5, server: 'c' },
        d2: { lastRead: 1, latest: 5 },
      },
      pings: { c4: { scope: 'c4', server: 'c', bulk: 2, bulkUntil: 0, ids: [] } },
    })
    const summary = parseSummary(unreadSummaryKey(st()))
    expect(summary.servers).toEqual([
      { name: 'c', pings: 2, channels: 1 },
      { name: 'a', pings: 0, channels: 2 },
    ])
    expect(summary.dms).toEqual({ pings: 0, unread: true })
  })

  test('counts the text channels the dot counts, once the server is loaded', () => {
    const channel = (id: number, kind: Channel['kind']): Channel =>
      ({ id, name: `c${id}`, kind, slowmode_seconds: 0 }) as Channel
    useStore.setState({
      me: me('alice', {
        servers: [
          {
            name: 'a',
            display_name: 'A',
            creator: null,
            is_admin: false,
            banner_color: null,
            icon_image: null,
            icon_kind: 'identicon' as const,
            name_color: null,
            profiles_mode: 'all' as const,
            timed_out_remaining: null,
            timed_out_until: null,
          },
        ],
      }),
      servers: { a: serverDetail('a', { channels: [channel(1, 'text'), channel(2, 'voice')] }) },
      reads: {
        c1: { lastRead: 1, latest: 2, server: 'a' },
        c2: { lastRead: 1, latest: 5, server: 'a' },
        c9: { lastRead: 1, latest: 5, server: 'a' },
      },
    })
    expect(parseSummary(unreadSummaryKey(st())).servers).toEqual([
      { name: 'a', pings: 0, channels: 1 },
    ])
  })
})

describe('home markup', () => {
  test('signed in: greeting by name, sections load with skeletons, no palette yet', () => {
    const html = render()
    expect(html).toContain('<span class="streamer">Alice A</span>')
    expect(html).toContain('Quick actions')
    expect(html).toContain('Create server')
    expect(html).toContain('Join server')
    expect(html).toContain('Message someone')
    expect(html.includes('Command palette')).toBe(false)
    expect(html).toContain('Loading notifications')
    expect(html).toContain('Loading friends')
    expect(html).toContain('Loading unread messages')
    expect(html).toContain('Pinned DMs')
    expect(html).toContain('data-pinned-dm="2"')
    expect(html).not.toContain('aria-label="Home tips"')
    expect(html).toContain('aria-label="More actions"')
    expect(html).toContain('aria-label="Start or open"')
    expect(html).toContain('>Profile</button>')
    expect(html).not.toContain('>My profile and posts<')
  })

  test('the palette action shows once the palette registers', () => {
    registerPalette(() => {})
    expect(render()).toContain('Command palette')
  })

  test('long P2P names and Add an instance share one scrolling account row', () => {
    const peer = shownPeer().useP2p
    const previous = peer.getState()
    const name = 'An unusually long P2P identity name'
    try {
      peer.setState({ enabled: true, name })
      const html = render()
      const row = /<div[^>]*aria-label="Accounts"[^>]*>.*?<\/div>/.exec(html)?.[0] ?? ''
      const opening = row.split('>')[0]
      expect(opening).toContain('overflow-x-auto')
      expect(opening).toContain('items-center')
      expect(row).toContain(name)
      const buttons = [...row.matchAll(/<button[^>]*>/g)]
      expect(buttons).toHaveLength(3)
      for (const [tag] of buttons) expect(tag).toContain('shrink-0')
      for (const [tag] of buttons.slice(0, 2)) expect(tag).toContain('max-w-full')
      expect(row).toContain('whitespace-nowrap">Add an instance')
    } finally {
      peer.setState(previous, true)
    }
  })

  test('streamer mode greets without the name', () => {
    useStore.setState({ streamer: true })
    const html = render()
    expect(html).toContain('Welcome back')
    expect(html.includes('Alice A')).toBe(false)
    expect(
      /data-pinned-dm="2"[^>]*data-tooltip="Direct message"|data-tooltip="Direct message"[^>]*data-pinned-dm="2"/.test(
        html
      )
    ).toBe(true)
  })

  test('pinned DM rows name the person outside streamer mode', () => {
    const html = render()
    expect(html.includes('data-tooltip="Direct message"')).toBe(false)
  })

  test('a new account gets the get started card', () => {
    useStore.setState({ dms: [dm(1, 'alice', true)], layout: emptyLayout })
    const html = render()
    expect(html).toContain('Get started')
    expect(html.includes('Jump back in')).toBe(false)
  })

  test('guests get the guest state without friends, inbox or DMs', () => {
    useStore.setState({ me: null, guest: true })
    const html = render()
    expect(html).toContain('Find a server')
    expect(html).toContain('Sign up')
    for (const word of [
      'Friends',
      'Inbox',
      'Pinned DMs',
      'Jump back in',
      'Message someone',
      'data-p2p-home',
      'P2P',
    ])
      expect(html.includes(word)).toBe(false)
  })
})

describe('rows of places', () => {
  afterEach(() => useStore.setState({ settings: saved.settings }))

  test('Jump back in and Unread draw the places of the instance and of P2P alike', () => {
    useStore.setState({
      me: me('alice', {
        servers: [
          {
            name: 's',
            display_name: 'Space',
            creator: null,
            is_admin: false,
            banner_color: null,
            icon_image: null,
            icon_kind: 'identicon' as const,
            name_color: null,
            profiles_mode: 'all' as const,
            timed_out_remaining: null,
            timed_out_until: null,
          },
        ],
      }),
      servers: {
        s: serverDetail('s', {
          display_name: 'Space',
          channels: [{ id: 1, name: 'general', kind: 'text' } as Channel],
        }),
      },
      readsReady: true,
      reads: {
        c1: { lastRead: 1, latest: 2, server: 's' },
        d2: { lastRead: 1, latest: 2 },
      },
    })
    Object.assign(p2pInitial(), {
      enabled: true,
      loading: false,
      status: 'online',
      me: 'me',
      contacts: [contact('dana')],
      rooms: { dm: { id: 'dm', peer: 'dana', seq: 1, unread: 1, pings: 0, lastTs: 0 } },
      servers: {
        club: peerServerView('club', 'me', {
          name: 'Club',
          channels: [{ id: 'talk', name: 'talk', kind: 'text' }],
          chans: { talk: { unread: 1, pings: 0, readSeq: 0 } },
        } as never),
      },
    })
    useHome.setState({
      prefs: {
        v: 1,
        tips: [],
        recents: [
          {
            kind: 'channel',
            server: 's',
            channelId: 1,
            channel: 'general',
            serverName: 'Space',
            at: 4,
          },
          { kind: 'dm', dmId: 2, at: 3 },
          { kind: 'p2p', room: 'club', ch: 'talk', at: 2 },
          { kind: 'p2p', room: 'dm', ch: null, at: 1 },
        ],
      },
    })
    const html = render()
    const row = (mark: string) => new RegExp(`<[^>]*${mark}[^>]*>.*?</(button|div)>`).exec(html)
    for (const key of ['c1', 'd2', 'pclub/talk', 'pdm'])
      expect(html).toContain(`data-recent="${key}"`)
    for (const id of ['dms', 'p2p_dms', 's', 'p2p:club'])
      expect(html).toContain(`data-unread-server="${id}"`)
    expect(row('data-recent="c1"')?.[0]).toContain('general')
    expect(row('data-recent="pclub/talk"')?.[0]).toContain('talk')
    expect(html).toContain('P2P direct message')
    expect(html).toContain('1 unread channel')
  })
})

describe('P2P on Home', () => {
  const cardTag = (html: string) => /<section[^>]*data-p2p-home[^>]*>/.exec(html)?.[0] ?? ''
  afterEach(() => useStore.setState({ settings: saved.settings }))

  test('P2P that is not turned on gets a dashed card that offers to turn it on', () => {
    const html = render()
    const tag = cardTag(html)
    for (const cls of ['border-2', 'border-dashed', 'border-tertiary/70'])
      expect(tag.split(/[\s"]/)).toContain(cls)
    expect(html).toContain('Peer-to-peer')
    expect(html).toContain('Turn on P2P')
    expect(html).toContain('Add P2P contact')
    expect(html).toContain('Join P2P server')
    for (const word of ['Show my code', 'contacts online', 'data-p2p-home-status'])
      expect(html.includes(word)).toBe(false)
  })

  test('an instance with P2P switched off shows no P2P card or actions', () => {
    useStore.setState({ settings: { ...st().settings, p2p: false } })
    const html = render()
    for (const word of ['data-p2p-home', 'Add P2P contact', 'Join P2P server', 'Turn on P2P'])
      expect(html.includes(word)).toBe(false)
    expect(html).toContain('Create server')
    const order = ['id="home-jump-back-in"', 'id="home-unread"', 'id="home-inbox"'].map(mark =>
      html.indexOf(mark)
    )
    expect(order.every(at => at >= 0)).toBe(true)
    expect(order).toEqual([...order].sort((a, b) => a - b))
    expect(html).toContain(
      '<div class="grid min-w-0 grid-cols-1 lg:grid-cols-2 gap-(--space-md) items-stretch">'
    )
    useStore.setState({ dms: [dm(1, 'alice', true)], layout: emptyLayout })
    expect(
      /<section aria-labelledby="home-get-started" class="[^"]*lg:col-span-2/.test(render())
    ).toBe(true)
  })

  test('Home offers P2P transfer with or without site backup storage', () => {
    const { instance, settings } = st()
    try {
      for (const available of [false, true]) {
        useStore.setState({
          instance: { features: { p2p_backup: available } } as never,
          settings: { ...settings, p2p: true, p2p_backup: false },
        })
        const html = render()
        expect(html).toContain('Transfer P2P')
        expect(html).not.toContain('P2P backups')
        expect(html).toContain('Turn on P2P')
      }
    } finally {
      useStore.setState({ instance, settings })
    }
  })

  test('the P2P status names the instance in a streamer span', () => {
    const { instance, instanceHost } = st()
    useStore.setState({
      instance: { name: 'Alpha', id: 'a', version: '1', api_version: '1' } as never,
      instanceHost: 'chat.a.test',
    })
    try {
      Object.assign(p2pInitial(), { enabled: true, loading: false, status: 'squatted' })
      const html = render()
      expect(html).toContain('blocking your P2P address on <span class="streamer">Alpha</span>')
      expect(html.split('<span class="streamer">Alpha</span>').join('')).not.toContain('Alpha')
    } finally {
      useStore.setState({ instance, instanceHost })
    }
  })

  test('running P2P shows its status, what waits for an answer and who is online', () => {
    Object.assign(p2pInitial(), {
      enabled: true,
      loading: false,
      status: 'online',
      contacts: [contact('dana'), contact('eve'), contact('asker', 'incoming')],
      presence: { dana: 'online' },
      serverInvites: [{ room: 'r', name: 'Club', from: 'dana', at: 1 }],
      transferAsks: [{ key: 'k', kind: 'take', from: 'dana', room: 'r', to: 'x', name: 'Club' }],
    })
    const html = render()
    expect(html).toContain('data-p2p-home-status="online"')
    expect(html).toContain('Online')
    expect(html).toContain('1 contact online')
    expect(html).toContain('1 message request')
    expect(html).toContain('1 server invite')
    expect(html).toContain('1 co-owner or transfer request')
    expect(html).toContain('data-p2p-home-contact="dana"')
    expect(html.includes('data-p2p-home-contact="eve"')).toBe(false)
    const avatar = /<button[^>]*data-p2p-home-contact="dana"[^>]*>/.exec(html)?.[0] ?? ''
    expect(avatar).toContain('data-long-press=""')
    for (const word of ['Add contact', 'Show my code', 'Join P2P server'])
      expect(html).toContain(word)
    expect(html.includes('Turn on P2P')).toBe(false)
  })

  test('streamer mode keeps contact names out of the card', () => {
    Object.assign(p2pInitial(), {
      enabled: true,
      status: 'online',
      contacts: [contact('dana')],
      presence: { dana: 'online' },
    })
    useStore.setState({ streamer: true })
    const html = render()
    expect(html).toContain('data-p2p-home-contact="dana"')
    expect(html.includes('Message dana')).toBe(false)
  })

  test('another tab running P2P is said so, with a way to use it here', () => {
    Object.assign(p2pInitial(), { enabled: true, elsewhere: true, status: 'online' })
    const html = render()
    expect(html).toContain('P2P is open in another tab.')
    expect(html).toContain('Use here')
    expect(html.includes('Show my code')).toBe(false)
  })

  test('in one column Unread comes first, then Peer-to-peer, then the rest', () => {
    const html = render()
    const order = [
      'Quick actions',
      'id="home-unread"',
      'data-p2p-home',
      'id="home-jump-back-in"',
      'id="home-inbox"',
      'id="home-pinned-dms"',
      'id="home-friends"',
    ].map(mark => html.indexOf(mark))
    expect(order.every(at => at >= 0)).toBe(true)
    expect(order).toEqual([...order].sort((a, b) => a - b))
  })

  test('a new account keeps Get started above the two columns', () => {
    useStore.setState({ dms: [dm(1, 'alice', true)], layout: emptyLayout })
    const html = render()
    const order = ['id="home-get-started"', 'data-p2p-home', 'id="home-inbox"'].map(mark =>
      html.indexOf(mark)
    )
    expect(order.every(at => at >= 0)).toBe(true)
    expect(order).toEqual([...order].sort((a, b) => a - b))
    expect(html.includes('id="home-unread"')).toBe(false)
  })
})
