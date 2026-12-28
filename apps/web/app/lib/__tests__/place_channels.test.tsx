import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelList } from '../../components/channel_list'
import { ProfileVoice } from '../../components/profile_voice'
import { PlaceHeader } from '../../components/server_header'
import { PlaceProvider } from '../place/react'
import { AccountProvider } from '../client/react'
import type { MemberView, ServerView } from '../p2p/server'
import { P } from '../p2p/state'
import { VIEW_MEMBERS } from '../member_list'
import { setMute } from '../notify'
import { channels, showChannelUnread, unfolded } from '../place/channels'
import { featureAt, isUnsupported } from '../place/feature'
import type { RChatState } from '../store_types'
import { ChannelPermBit, type Channel } from '../types'
import { channelTarget } from '../viewing'
import { member, serverDetail, textChannel } from './fixtures'
import { peerServerView } from './peer_fixture'
import { placeContract, type ContractWorld } from './helpers/place_contract'
import { client } from '../client/client'
import { closePalette } from '../palette_store'
import { registerAppActions } from '../actions'

// Ann's side of a server or room she manages: one loose channel on screen, and a category with
// a text channel and a private voice channel. What the side is asked is recorded.
const seat = (world: ContractWorld, calls: unknown[][]) => {
  const { place } = world.ann
  if (place.kind === 'hostedServer') {
    const list = [
      { ...textChannel(1), category_id: null, position: 0 },
      { ...textChannel(2), category_id: 9, position: 0, topic: 'Discuss arrangements here.' },
      { ...textChannel(3), kind: 'voice', category_id: 9, position: 1, restrict_view: true },
    ] as unknown as Channel[]
    const state = {
      servers: {
        [world.server]: serverDetail(world.server, {
          channels: list,
          categories: [{ id: 9, name: 'Deck', position: 0 }],
        } as never),
      },
      view: { kind: 'channel', server: world.server, channelId: 1 },
      me: {
        ...world.ann.account.store.getState().me,
        servers: [{ name: world.server, is_admin: true, creator: 'ann' }],
      },
      openChannel: async (...a: unknown[]) => void calls.push(['open', ...a]),
      setCategoriesCollapsed: (server: string, ids: number[], collapsed: boolean) => {
        calls.push(['fold', server, ids, collapsed])
        const s = world.ann.account.store.getState()
        world.ann.account.store.setState({
          layout: { ...s.layout, collapsed: collapsed ? { [server]: ids } : {} },
        })
      },
    } as unknown as Partial<RChatState>
    world.ann.account.store.setState(state)
    Object.assign(world.ann.account.store.getInitialState(), world.ann.account.store.getState())
  } else if (place.kind === 'p2pRoom') {
    const view = {
      ...peerServerView(world.room, 'A'),
      name: 'Harbor',
      me: 'join',
      perms: P.ManageChannels | P.Invite,
      owners: ['A'],
      color: 0x336699,
      colors: { banner: null, name: '#ffffff' },
      members: [],
      channels: [
        { id: 'c1', name: 'c1', kind: 'text', pos: 0, cat: null },
        {
          id: 'c2',
          name: 'c2',
          kind: 'text',
          pos: 0,
          cat: 'k9',
          topic: 'Discuss arrangements here.',
        },
        { id: 'c3', name: 'c3', kind: 'voice', pos: 1, cat: 'k9', restrict_view: true },
      ],
      categories: [{ id: 'k9', name: 'Deck', pos: 0 }],
      store: { on: false },
      online: 1,
      joined: 2,
    } as unknown as ServerView
    const state = { servers: { [world.room]: view }, server: { room: world.room, ch: 'c1' } }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state, { me: 'A' })
    Object.assign(place.app.p2pServer, {
      openChannel: async (id: string) => void calls.push(['open', id]),
    })
  }
  return featureAt(channels, place)
}

placeContract(channels, (kind, world) => {
  const hosted = kind === 'hostedServer'
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no channels', () => {
      const here = seat(world(), [])
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const listed = (calls: unknown[][] = []) => {
    const here = seat(world(), calls)
    if (isUnsupported(here)) throw new Error(here.line)
    return here
  }
  const ids = hosted ? ['1', '2', '3', '9'] : ['c1', 'c2', 'c3', 'k9']

  test('the channels come in their categories, with the one on screen marked', () => {
    const here = listed()
    const state = here.state.get()
    expect(here.state.get()).toBe(state)
    expect([state.ready, state.canManage, state.empty]).toEqual([true, true, null])
    expect(state.uncategorized.map(c => [c.key, c.name, c.kind, c.active])).toEqual([
      [ids[0], 'c1', 'text', true],
    ])
    expect(state.categories.map(g => [g.key, g.name, g.open])).toEqual([[ids[3], 'Deck', true]])
    expect(state.categories[0].channels[0].topic).toBe('Discuss arrangements here.')
    expect(state.uncategorized[0].topic).toBeUndefined()
    expect(state.categories[0].channels.map(c => [c.key, c.kind, c.private])).toEqual([
      [ids[1], 'text', false],
      [ids[2], 'voice', true],
    ])
  })

  test('the description follows this profile’s viewing choice while the list is open', () => {
    const here = listed()
    const { ann, room, server } = world()
    const app = ann.app
    const target = app
      ? app.peerTarget(app.useP2p.getState(), room, ids[1])!
      : channelTarget(ann.name, 'instance', server, { id: 2 }, ann.account.conn)
    const topic = () => here.state.get().categories[0].channels[0].topic
    const observed: (string | undefined)[] = []
    const stop = here.state.subscribe(() => observed.push(topic()))
    try {
      expect(topic()).toBe('Discuss arrangements here.')
      ann.account.viewing.markPersonally(target, true)
      expect(observed.at(-1)).toBeUndefined()
      expect(topic()).toBeUndefined()
      ann.account.viewing.markPersonally(target, false)
      expect(observed.at(-1)).toBe('Discuss arrangements here.')
    } finally {
      stop()
      ann.account.viewing.markPersonally(target, false)
    }
  })

  test('a folded category keeps only the channel on screen', () => {
    const calls: unknown[][] = []
    const here = listed(calls)
    here.setOpen(ids[3], false)
    const [category] = here.state.get().categories
    expect(category.open).toBe(false)
    expect(unfolded(category)).toEqual([])
    here.setOpen(ids[3], true)
    expect(here.state.get().categories[0].open).toBe(true)
    here.open(ids[1])
    expect(calls.at(-1)).toEqual(hosted ? ['open', world().server, 2] : ['open', 'c2'])
  })

  test('a text row ends with what is unread there and who types', () => {
    const here = listed()
    const { ann } = world()
    const quiet = here.ends.get()
    expect(here.ends.get()).toBe(quiet)
    expect([...quiet.of.keys()]).toEqual([ids[0], ids[1]])
    expect(quiet.of.get(ids[1])).toMatchObject({
      muted: false,
      pings: 0,
      unread: false,
      typers: [],
    })
    if (hosted)
      ann.account.store.setState({
        typingOn: true,
        typing: { c2: { bob: { name: 'Bob', until: Number.MAX_SAFE_INTEGER } } },
      })
    else if (ann.app) {
      ann.account.store.setState({ typingOn: true })
      ann.app.useP2p.setState(s => ({
        serverTyping: { [`${world().room}/c2`]: ['B'] },
        servers: {
          [world().room]: {
            ...s.servers[world().room],
            chans: { c2: { unread: true, pings: 2 } },
          } as never,
        },
      }))
    }
    const busy = here.ends.get().of.get(ids[1])
    expect(busy?.typers).toHaveLength(1)
    if (!hosted) expect(busy).toMatchObject({ unread: true, bold: true, pings: 2 })
    expect(here.ends.get().server).toBe(hosted ? world().server : null)
    here.setOpen(ids[3], false)
    Object.assign(ann.account.store.getInitialState(), ann.account.store.getState())
    if (ann.app) Object.assign(ann.app.useP2p.getInitialState(), ann.app.useP2p.getState())
    const html = renderToStaticMarkup(
      <AccountProvider session={ann.account}>
        <ChannelList channels={here} state={here.state.get()} />
      </AccountProvider>
    )
    expect(html).toContain(hosted ? 'data-typing-dots' : '>2<')
    if (!hosted) {
      expect(html.match(/data-unread-target="message"/g)).toHaveLength(1)
      expect(html).not.toContain('data-unread-target="mention"')
    }
  })

  test('typing pictures use the visible member and follow channel member access', () => {
    const here = listed()
    const { ann, room, server } = world()
    const { store } = ann.account
    store.setState(s => ({ typingOn: true, settings: { ...s.settings, member_lists: true } }))
    if (hosted) {
      const detail = store.getState().servers[server]
      store.setState({
        servers: { [server]: { ...detail, hide_members: false, my_perms: VIEW_MEMBERS } },
        typing: { c2: { bob: { name: 'Bob', until: Number.MAX_SAFE_INTEGER } } },
      })
    } else if (ann.app) {
      const v = ann.app.useP2p.getState().servers[room]
      ann.app.useP2p.setState({
        me: 'A',
        servers: {
          [room]: {
            ...v,
            owners: [],
            rules: 3,
            perms: 0,
            memberList: { hide: false, roles: null, channels: [] },
          },
        },
        serverTyping: { [`${room}/c2`]: ['B'] },
      })
    }
    const typers = () => here.ends.get().of.get(ids[1])!.typers
    expect(typers().map(t => t.person?.username)).toEqual([hosted ? 'bob' : 'B'])
    store.setState(s => ({ settings: { ...s.settings, member_lists: false } }))
    expect(typers().map(t => t.person)).toEqual([null])
    if (hosted) expect(here.ends.get().ask).not.toContain('bob')
    store.setState({ typingOn: false })
    expect(typers()).toEqual([])
  })

  test('a muted channel can show its own unread dot while its folded category stays quiet', () => {
    const here = listed()
    const { ann, room, server } = world()
    const { store } = ann.account
    const scope = here.ends.get().of.get(ids[1])!.scope
    store.setState(s => ({ notifyPrefs: setMute(s.notifyPrefs, scope, 'forever') }))
    if (hosted) {
      store.setState({ reads: { c2: { server, lastRead: 1, latest: 2 } } })
    } else if (ann.app) {
      const view = ann.app.useP2p.getState().servers[room]
      ann.app.useP2p.setState({
        servers: { [room]: { ...view, chans: { c2: { unread: 1, pings: 0, readSeq: 1 } } } },
      })
    }
    const row = here.ends.get().of.get(ids[1])!
    expect(row).toMatchObject({ muted: true, bold: false, unread: true, pings: 0 })
    expect(showChannelUnread(row, true)).toBe(true)
    expect(showChannelUnread(row, false)).toBe(false)
    const draw = () => {
      Object.assign(store.getInitialState(), store.getState())
      if (ann.app) Object.assign(ann.app.useP2p.getInitialState(), ann.app.useP2p.getState())
      return renderToStaticMarkup(
        <AccountProvider session={ann.account}>
          <ChannelList channels={here} state={here.state.get()} />
        </AccountProvider>
      )
    }
    expect(draw()).toContain('title="Unread"')
    here.setOpen(ids[3], false)
    expect(draw()).not.toContain('title="Unread"')
    store.setState(s => ({ notifyPrefs: setMute(s.notifyPrefs, scope, null) }))
    expect(draw()).toContain('title="Unread"')
  })

  test('categories and profiles show only the voice participants visible in the channel', () => {
    const here = listed()
    const { ann, server, room } = world()
    const users = ['ada', 'bea', 'cal', 'dee']
    const name = 'Skipper'
    const perms = ChannelPermBit.Connect | ChannelPermBit.ViewChannels | VIEW_MEMBERS
    if (hosted) {
      const detail = ann.account.store.getState().servers[server]
      ann.account.store.setState({
        servers: {
          [server]: {
            ...detail,
            hide_members: false,
            my_perms: VIEW_MEMBERS,
            channels: detail.channels.map(c =>
              c.kind === 'voice' ? { ...c, user_limit: 1, my_perms: perms } : c
            ),
          },
        },
        settings: {
          ...ann.account.store.getState().settings,
          server_profiles: true,
          display_names: true,
        },
        memberInfo: {
          [server]: {
            ada: member('ada', {
              profile: { name, avatar_kind: 'color', avatar_color: '#446688', avatar_image: null },
            }),
          },
        },
        voiceUsers: { 3: [...users, 'ada'] },
      })
    } else if (ann.app) {
      const view = ann.app.useP2p.getState().servers[room]
      ann.app.useP2p.setState({
        me: 'A',
        servers: {
          [room]: {
            ...view,
            owners: [],
            rules: 3,
            perms: 0,
            memberList: { hide: false, roles: null, channels: [] },
            channels: view.channels.map(c =>
              c.kind === 'voice' ? { ...c, userLimit: 1, perms } : c
            ),
            members: users.map((ik): MemberView => ({
              ik,
              m: 'join',
              name: ik === 'ada' ? name : ik,
              ...(ik === 'ada' ? { nick: name, av: { kind: 'color', bg: '#446688' } } : {}),
              owner: false,
              online: true,
              contact: false,
              below: false,
              waits: false,
              myInvite: false,
              unban: false,
              roles: [],
              top: null,
            })),
            voice: {
              c3: [...users, 'ada'].map(ik => ({
                ik,
                muted: false,
                deafened: false,
                video: false,
              })),
            },
          },
        },
      })
    }
    const markup = (who?: string) => {
      Object.assign(ann.account.store.getInitialState(), ann.account.store.getState())
      if (ann.app) Object.assign(ann.app.useP2p.getInitialState(), ann.app.useP2p.getState())
      return renderToStaticMarkup(
        <AccountProvider session={ann.account}>
          {who && (ann.place.kind === 'p2pRoom' || ann.place.kind === 'hostedServer') ? (
            <ProfileVoice place={ann.place} who={who} close={() => {}} />
          ) : (
            <ChannelList channels={here} state={here.state.get()} />
          )}
        </AccountProvider>
      )
    }
    expect(markup()).not.toContain('dee in voice')
    here.setOpen(ids[3], false)
    expect(markup()).toContain('Skipper, bea, cal, dee in voice')
    expect(markup()).toContain('#446688')
    expect(markup()).toContain('>+1<')
    const profile = markup('ada')
    expect(profile).toContain('data-profile-voice')
    expect(profile).toContain('This channel is full')
    expect(profile).toContain('aria-disabled="true"')
    expect(profile).toContain('Skipper, bea, cal, dee in voice')
    expect(profile).toContain('#446688')
    expect(profile).not.toContain('>+1<')
    expect(markup('nobody')).toBe('')
    ann.account.store.setState({ streamer: true })
    expect(markup()).toContain('aria-label="People in voice"')
    expect(markup()).not.toContain('Skipper, bea')
    expect(markup('ada')).not.toContain('Skipper')
    ann.account.store.setState({ streamer: false })
    if (hosted) {
      const current = ann.account.store.getState().servers[server]
      ann.account.store.setState({
        servers: {
          [server]: {
            ...current,
            channels: current.channels.map(c => (c.kind === 'voice' ? { ...c, my_perms: 0n } : c)),
          },
        },
      })
      expect(here.ends.get().voices.has(ids[2])).toBe(false)
      ann.account.store.setState({ servers: { [server]: current } })
    } else if (ann.app) {
      const current = ann.app.useP2p.getState().servers[room]
      ann.app.useP2p.setState({
        servers: {
          [room]: { ...current, memberList: { ...current.memberList, channels: [ids[2]] } },
        },
      })
      expect(here.ends.get().voices.has(ids[2])).toBe(false)
      ann.app.useP2p.setState({ servers: { [room]: current }, voice: { room, ch: ids[2] } })
      expect(unfolded(here.state.get().categories[0]).map(c => c.key)).toEqual([ids[2]])
      expect(markup()).not.toContain('dee in voice')
      ann.app.useP2p.setState({ voice: null })
    }
    expect(markup()).toContain('dee in voice')
    ann.account.store.setState(s => ({ settings: { ...s.settings, member_lists: false } }))
    expect(here.ends.get().voices.has(ids[2])).toBe(false)
    expect(markup()).not.toContain('dee in voice')
    expect(markup()).not.toContain('>+1<')
    expect(markup('ada')).toBe('')
  })

  test('a new channel is named in the list, in a category or outside any', async () => {
    const calls: unknown[][] = []
    const here = listed(calls)
    const { ann } = world()
    if (hosted)
      ann.account.store.setState({
        createChannel: async (...a: unknown[]) => void calls.push(['create', ...a]),
      } as never)
    else if (ann.app)
      Object.assign(ann.app.p2pServer, {
        addChannel: async (...a: unknown[]) => {
          calls.push(['create', ...a])
          return null
        },
        addChannelIn: async (...a: unknown[]) => {
          calls.push(['create in', ...a])
          return null
        },
      })
    expect(here.draft.get()).toBeNull()
    here.setOpen(ids[3], false)
    here.startCreate(ids[3])
    expect(here.state.get().categories[0].open).toBe(true)
    here.nameDraft(' galley ')
    here.setDraftKind('voice')
    expect(here.draft.get()).toMatchObject({
      mode: 'create',
      category: ids[3],
      kind: 'voice',
      name: ' galley ',
    })
    const html = renderToStaticMarkup(
      <AccountProvider session={ann.account}>
        <ChannelList channels={here} state={here.state.get()} />
      </AccountProvider>
    )
    expect(html).toContain('aria-label="New channel name"')
    // Leave a usable input when the three channel types need a line of their own.
    expect(html).toMatch(/<input[^>]*aria-label="New channel name"[^>]*grow basis-20/)
    expect(html).toMatch(
      /<span[^>]*flex-wrap[^>]*><span[^>]*flex-wrap[^>]*><button[^>]*aria-label="Text channel"/
    )
    expect(html).toContain('aria-label="Voice channel"')
    expect(html.includes('Text only')).toBe(false)
    calls.length = 0
    here.submitDraft()
    await Promise.resolve()
    expect(here.draft.get()).toBeNull()
    expect(calls).toEqual([
      hosted
        ? ['create', world().server, 'galley', 'voice', 9, false]
        : ['create in', world().room, 'galley', 'k9', 'voice'],
    ])
    calls.length = 0
    here.startCreate(null)
    here.submitDraft()
    here.startCreate(null)
    here.dropDraft()
    expect(calls.filter(c => String(c[0]).startsWith('create'))).toEqual([])
    expect(here.draft.get()).toBeNull()
  })

  test('renaming a sidebar channel edits its own name and leaves its topic alone', () => {
    const here = listed()
    const { ann, room } = world()
    const calls: unknown[][] = []
    if (ann.app)
      Object.assign(ann.app.p2pServer, {
        editChannel: async (...args: unknown[]) => {
          calls.push(args)
        },
      })
    else
      ann.account.store.setState({
        renameChannel: async (...args) => {
          calls.push(args)
        },
      })
    here.startRename(ids[1])
    expect(here.draft.get()).toMatchObject({ mode: 'rename', key: ids[1], name: 'c2' })
    const html = renderToStaticMarkup(
      <AccountProvider session={ann.account}>
        <PlaceProvider place={ann.place}>
          <ChannelList channels={here} state={here.state.get()} />
        </PlaceProvider>
      </AccountProvider>
    )
    expect(html).toContain('aria-label="Channel name"')
    here.nameDraft('  library  ')
    here.submitDraft()
    expect(here.draft.get()).toBeNull()
    expect(calls).toEqual([hosted ? [2, 'library'] : [room, ids[1], { name: 'library' }]])
    here.startRename(ids[1])
    here.dropDraft()
    here.submitDraft()
    expect(calls).toHaveLength(1)
  })

  test('one list draws either side', () => {
    const here = listed()
    const html = renderToStaticMarkup(
      <AccountProvider session={world().ann.account}>
        <PlaceProvider place={world().ann.place}>
          <ChannelList channels={here} state={here.state.get()} />
        </PlaceProvider>
      </AccountProvider>
    )
    expect(html).toContain('c1')
    expect(html).toContain('Deck')
    expect(html).toContain('data-voice-channel="c3"')
    expect(html).toContain('aria-expanded="true"')
    expect(html).toContain('>Channels<')
    expect(html).toContain('aria-label="Create category"')
    expect(html).toContain('aria-label="Create channel"')
  })

  test('the header says what the server is called and what it offers, and one header draws it', () => {
    const calls: unknown[][] = []
    const here = listed(calls)
    const head = here.head.get()
    expect(here.head.get()).toBe(head)
    expect(head).toMatchObject({ logo: false, peer: !hosted, canSet: true })
    if (!hosted) expect([head?.banner, head?.nameColor]).toEqual(['#336699', '#ffffff'])
    expect(head?.line === null).toBe(hosted)
    const html = renderToStaticMarkup(
      <AccountProvider session={world().ann.account}>
        <PlaceHeader channels={here} />
      </AccountProvider>
    )
    expect(html).toContain('data-server-name')
    expect(html).toContain('aria-label="Server settings"')
    expect(html.includes('online')).toBe(!hosted)
    expect(html).toContain('aria-label="Invite people"')
    const opened: unknown[] = []
    world().ann.account.store.setState({
      openDialog: (d: unknown) => void opened.push(d),
    } as never)
    const { app } = world().ann
    if (app) Object.assign(app.p2p, { openDialog: (d: unknown) => void opened.push(d) })
    here.invite()
    expect(opened).toEqual([
      hosted
        ? { kind: 'server_invite', server: world().server }
        : { kind: 'server_invite', room: world().room },
    ])
  })

  test('a new category is asked for on the side of the place', () => {
    const calls: unknown[][] = []
    const here = listed(calls)
    if (hosted)
      world().ann.account.store.setState({
        openDialog: (d: unknown) => void calls.push(['dialog', d]),
      } as never)
    registerAppActions()
    here.addCategory(4, 5)
    expect(calls).toEqual([])
    const palette = client.palette.store.getState()
    expect(palette.open).toBe(true)
    expect(palette.view.kind === 'arg' ? palette.view.item.id : null).toBe('server_create_category')
    closePalette()
  })
})
