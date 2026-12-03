import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { VoiceRow } from '../../components/voice_row'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import type { ServerView } from '../p2p/server'
import { RULES_NEXT } from '../p2p/acl/rules'
import type { ChannelEntry } from '../place/channels'
import { featureAt, isUnsupported } from '../place/feature'
import { PlaceProvider } from '../place/react'
import { voice } from '../place/voice'
import { stage } from '../place/stage'
import type { RChatState } from '../store_types'
import { ChannelPermBit as B, type Channel } from '../types'
import { serverDetail, textChannel, me } from './fixtures'
import { placeContract, type ContractWorld } from './helpers/place_contract'

// Ann's side of a server or room with Bob, muted, in its voice channel, and what the side is
// asked recorded.
type Room = {
  limit?: number
  empty?: boolean
  move?: boolean
  connected?: boolean
  sensitive?: boolean
  // Bob said his camera is on and he shares his screen.
  shows?: boolean
}
const seat = (
  world: ContractWorld,
  calls: unknown[][],
  {
    limit,
    empty = false,
    move = false,
    connected = false,
    sensitive = false,
    shows = false,
  }: Room = {}
) => {
  const shown = shows ? { camera: true, screen: true } : {}
  const { place } = world.ann
  const perms = B.ViewChannels | B.Connect | (move ? B.MoveMembers : 0n)
  if (place.kind === 'hostedServer') {
    const state = {
      me: { ...me('ann'), servers: [{ name: world.server, is_admin: false }] },
      servers: {
        [world.server]: serverDetail(world.server, {
          channels: [
            {
              ...textChannel(3),
              name: 'deck',
              kind: 'voice',
              ...(limit === undefined ? {} : { user_limit: limit }),
              my_perms: perms,
              sensitive,
            },
          ] satisfies Channel[],
        }),
      },
      voice: connected ? { server: world.server, channelId: 3 } : null,
      voiceUsers: { 3: empty ? [] : ['bob'] },
      voiceAudio: { 3: { bob: { muted: true, deafened: false, ...shown } } },
      joinVoice: async (...a: unknown[]) => void calls.push(['join', ...a]),
    } as unknown as Partial<RChatState>
    world.ann.account.store.setState(state)
    Object.assign(world.ann.account.store.getInitialState(), world.ann.account.store.getState())
  } else if (place.kind === 'p2pRoom') {
    const view = {
      id: world.room,
      name: 'Harbor',
      me: 'join',
      perms: -1,
      rules: RULES_NEXT,
      owners: [],
      members: [{ ik: 'B', name: 'Bob' }],
      memberList: { hide: false, roles: null, channels: [] },
      colors: { banner: null, name: null },
      features: {},
      join: { mode: 'invite', listed: false, pw: null },
      pause: null,
      fileKeep: 0,
      hooks: [],
      hooksManaged: false,
      channels: [
        {
          id: 'c3',
          name: 'deck',
          kind: 'voice',
          ...(limit === undefined ? {} : { userLimit: limit }),
          perms,
          sensitive,
        },
      ],
      voice: {
        c3: empty ? [] : [{ ik: 'B', video: shows, muted: true, deafened: false, ...shown }],
      },
    } as unknown as ServerView
    const state = {
      servers: { [world.room]: view },
      voice: connected ? { room: world.room, ch: 'c3' } : null,
    }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state, { me: 'A' })
    Object.assign(place.app.p2pVoice, {
      join: async (...a: unknown[]) => void calls.push(['join', ...a]),
    })
  }
  return featureAt(voice, place)
}

placeContract(voice, (kind, world) => {
  const hosted = kind === 'hostedServer'
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no voice channels', () => {
      const here = seat(world(), [])
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const key = hosted ? '3' : 'c3'
  const open = (calls: unknown[][] = [], room: Room = {}) => {
    const here = seat(world(), calls, room)
    if (isUnsupported(here)) throw new Error(here.line)
    return here
  }

  test('a channel lists who is in it, and how they sound', () => {
    const here = open()
    const state = here.channel(key).get()
    expect(here.channel(key).get()).toBe(state)
    expect(state.connected).toBe(false)
    expect(state.userLimit).toBe(0)
    expect(state.seats.map(s => [s.key, s.self, s.face.kind, s.status.mic, s.speaking])).toEqual([
      [hosted ? 'bob' : 'B', false, hosted ? 'account' : 'key', 'self', false],
    ])
    expect(here.channel(hosted ? '4' : 'c4').get().seats).toEqual([])
  })

  test('someone outside the channel sees whose camera is on and who shares a screen', () => {
    const shown = () =>
      open([], { shows: true })
        .channel(key)
        .get()
        .seats.map(s => [s.camera, s.live])
    expect(
      open()
        .channel(key)
        .get()
        .seats.map(s => [s.camera, s.live])
    ).toEqual([[false, false]])
    expect(shown()).toEqual([[true, true]])
    const html = render()
    expect(html).toContain('aria-label="Sharing their screen"')
    expect(html).toContain('>LIVE<')
    expect(html).not.toContain('Open screen share')
  })

  test('entering a channel you are not in joins it', () => {
    const calls: unknown[][] = []
    open(calls).enter(key)
    expect(calls).toEqual([hosted ? ['join', world().server, 3] : ['join', world().room, 'c3']])
  })

  const render = () => {
    const { ann } = world()
    const channel: ChannelEntry = {
      key,
      name: 'deck',
      kind: 'voice',
      private: true,
      active: false,
      connected: false,
    }
    return renderToStaticMarkup(
      <AccountProvider session={ann.account}>
        <P2pProvider identity={ann.app}>
          <PlaceProvider place={ann.place}>
            <VoiceRow channel={channel} own={false} menu={() => {}} />
          </PlaceProvider>
        </P2pProvider>
      </AccountProvider>
    )
  }

  test('one row draws either side', () => {
    open()
    const html = render()
    expect(html).toContain('Join voice channel deck, 1 connected')
    expect(html).toContain('title="1 in voice"')
    expect(html).toContain('aria-label="Private channel"')
    expect(html.replace(/<[^>]+>/g, ' ')).toContain(hosted ? 'bob' : 'Bob')
  })

  test('a configured, empty voice channel shows its limit and can be joined', () => {
    const calls: unknown[][] = []
    const here = open(calls, { limit: 3, empty: true })
    const html = render()
    expect(html).toContain('Join voice channel deck, 0 of 3 connected')
    expect(html).toContain('>00</span>')
    expect(html).toContain('>03</span>')
    here.enter(key)
    expect(calls).toHaveLength(1)
  })

  test('a voice row behind a viewing choice shows neither the count nor whether a seat is open', () => {
    const here = open([], { limit: 1, sensitive: true })
    expect(here.channel(key).get().seats).toHaveLength(0)
    const html = render()
    expect(html).not.toContain('1 of 1')
    expect(html).not.toContain('0 of 1')
    expect(html).not.toContain('This channel is full')
  })

  test('the row and stage decline a full channel, and open again when a seat leaves', () => {
    const calls: unknown[][] = []
    const here = open(calls, { limit: 1 })
    const stages = featureAt(stage, world().ann.place)
    if (isUnsupported(stages)) throw new Error(stages.line)
    const room = stages.at(key)
    expect(room.state.get().join).toEqual({ kind: 'shut', line: 'This channel is full' })
    const html = render()
    expect(html).toContain('Join voice channel deck, 1 of 1 connected. This channel is full')
    expect(html).toContain('aria-disabled="true"')
    expect(html).toContain('bg-error-container')
    here.enter(key)
    expect(calls).toHaveLength(0)
    expect(world().ann.account.store.getState().error).toBe('This channel is full')
    open(calls, { limit: 1, empty: true })
    expect(room.state.get().join).toEqual({ kind: 'join', can: true })
    here.enter(key)
    expect(calls).toHaveLength(1)
  })

  test('a full room keeps its full tone for someone with Move members and for its current connection', () => {
    const calls: unknown[][] = []
    open(calls, { limit: 1, move: true }).enter(key)
    expect(calls).toHaveLength(1)
    expect(render()).toContain('bg-error-container')
    expect(render()).not.toContain('aria-disabled="true"')
    open(calls, { limit: 1, connected: true })
    expect(render()).toContain('Open voice channel deck, 1 of 1 connected')
    expect(render()).not.toContain('This channel is full')
  })
})
