import { expect, test } from 'bun:test'
import type { ServerView } from '../p2p/server'
import { call } from '../place/call'
import { featureAt, isUnsupported } from '../place/feature'
import type { RChatState } from '../store_types'
import { serverDetail, user } from './fixtures'
import { placeContract, type ContractWorld } from './helpers/place_contract'

// Ann's side holding the call or voice channel of the place, muted, with Bob timed out in a room.
const seat = (world: ContractWorld, calls: unknown[][], holds = true) => {
  const { place, account, app } = world.ann
  const later = Date.now() + 60_000
  account.store.setState({
    me: { ...user('ann'), servers: [{ name: world.server }] },
    servers: { [world.server]: serverDetail(world.server) },
    selfAudio: { ...account.store.getState().selfAudio, muted: true },
    voice: holds && place.kind === 'hostedServer' ? { server: world.server, channelId: 1 } : null,
    call:
      holds && place.kind === 'hostedDm'
        ? { dmId: world.dmId, from: 'ann', kind: 'rtc', state: 'active' }
        : null,
    voiceMuted: {},
    voiceHushed: {},
    leaveVoice: () => void calls.push(['leave']),
    hangupCall: () => void calls.push(['leave']),
  } as unknown as Partial<RChatState>)
  if (app) {
    const view = {
      id: world.room,
      me: 'join',
      channels: [{ id: 'v1', kind: 'voice', perms: 2n ** 40n - 1n }],
      members: [{ ik: 'B', name: 'Bob', m: 'join', timeoutUntil: later }],
      voice: { v1: [] },
    } as unknown as ServerView
    app.useP2p.setState({
      servers: { [world.room]: view },
      voice: holds && place.kind === 'p2pRoom' ? { room: world.room, ch: 'v1' } : null,
      call:
        holds && place.kind === 'p2pDm' ? ({ room: world.room, state: 'active' } as never) : null,
    } as never)
    Object.assign(app.p2pVoice, { leave: () => void calls.push(['leave']) })
    Object.assign(app.p2pCall, { hangup: () => void calls.push(['leave']) })
  }
  const here = featureAt(call, place)
  if (isUnsupported(here)) throw new Error(here.line)
  return here
}

placeContract(call, (kind, world) => {
  const channel = kind === 'hostedServer' || kind === 'p2pRoom'

  test('a place that holds no call says so', () => {
    const state = seat(world(), [], false).state.get()
    expect(state.live).toBe(false)
    expect(state.channel).toBe(channel)
  })

  test('the place that holds the call says how it stands, and leaving goes to its side', () => {
    const calls: unknown[][] = []
    const here = seat(world(), calls)
    const state = here.state.get()
    expect(here.state.get()).toBe(state)
    expect([state.live, state.channel, state.muted]).toEqual([true, channel, true])
    expect(state.timeouts.map(t => t.who)).toEqual(kind === 'p2pRoom' ? ['B'] : [])
    here.leave()
    expect(calls).toEqual([['leave']])
  })
})
