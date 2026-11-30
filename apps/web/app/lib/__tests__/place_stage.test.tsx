import { expect, test } from 'bun:test'
import type { ServerView } from '../p2p/server'
import { featureAt, isUnsupported } from '../place/feature'
import { stage } from '../place/stage'
import type { RChatState } from '../store_types'
import { serverDetail, textChannel, user } from './fixtures'
import { placeContract, type ContractWorld } from './helpers/place_contract'

// Ann's side with Bob on the stage of the place: in voice channel 1 or v1, or calling her.
const seat = (world: ContractWorld, calls: unknown[][]) => {
  const { place, account, app } = world.ann
  const voiceChannel = { ...textChannel(1), kind: 'voice', topic: 'talk here' }
  account.store.setState({
    me: { ...user('ann'), servers: [{ name: world.server }] },
    guest: false,
    servers: { [world.server]: serverDetail(world.server, { channels: [voiceChannel] as never }) },
    voiceUsers: { 1: ['bob'] },
    voiceAudio: { 1: { bob: { muted: true, deafened: false } } },
    voice: null,
    call:
      place.kind === 'hostedDm'
        ? {
            dmId: world.dmId,
            from: 'bob',
            kind: 'rtc',
            state: 'ringing',
            dmUsers: ['bob', 'ann'],
            video: false,
            since: null,
          }
        : null,
    dms: [{ id: world.dmId, other: user('bob'), last_message_at: null }],
    joinVoice: async (...a: unknown[]) => void calls.push(['join', ...a]),
  } as unknown as Partial<RChatState>)
  if (app) {
    const view = {
      id: world.room,
      me: 'join',
      channels: [{ id: 'v1', kind: 'voice', perms: 2n ** 40n - 1n }],
      members: [{ ik: 'B', name: 'Bob', m: 'join' }],
      voice: { v1: [{ ik: 'B', muted: false, deafened: false }] },
    } as unknown as ServerView
    app.useP2p.setState({
      me: 'A',
      servers: { [world.room]: view },
      contacts: [{ ik: 'B', name: 'Bob', state: 'mutual' }],
      call:
        place.kind === 'p2pDm'
          ? ({
              room: world.room,
              peer: 'B',
              dir: 'out',
              state: 'ringing',
              video: false,
              since: null,
            } as never)
          : null,
    } as never)
    Object.assign(app.p2pVoice, {
      join: async (...a: unknown[]) => void calls.push(['join', ...a]),
    })
  }
  const here = featureAt(stage, place)
  if (isUnsupported(here)) throw new Error(here.line)
  return here.at(place.kind === 'hostedServer' ? '1' : place.kind === 'p2pRoom' ? 'v1' : null)
}

placeContract(stage, (kind, world) => {
  const channel = kind === 'hostedServer' || kind === 'p2pRoom'

  test('who sits on the stage, and what the reader may do there', () => {
    const calls: unknown[][] = []
    const here = seat(world(), calls)
    const st = here.state.get()
    expect(here.state.get()).toBe(st)
    expect(st.joined).toBe(false)
    expect(st.local).toBe(kind === 'p2pRoom' || kind === 'p2pDm')
    if (channel) {
      expect(st.users).toEqual([kind === 'hostedServer' ? 'bob' : 'B'])
      expect(st.join).toEqual({ kind: 'join', can: true })
      here.join()
      expect(calls[0]?.[0]).toBe('join')
    } else {
      expect(st.head?.kind).toBe(kind === 'hostedDm' ? 'dm' : 'contact')
      expect(st.join).toEqual({ kind: 'none' })
    }
    if (kind === 'hostedServer') {
      expect(st.roster('bob')).toEqual({ muted: true, deafened: false })
      expect(st.topic?.topic).toBe('talk here')
    }
    if (kind === 'p2pRoom') expect(st.mesh).toHaveLength(1)
  })
})
