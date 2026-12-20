import { ops, type Leaderboard, type MemberCounter } from '../api/gen'
import { ask, sendTo } from '../asks'
import { p2pMembersHidden, serverMembersHidden } from '../member_list'
import { automationsOf, type AutomationsAt, type AutomationsPlace } from './automations'

export interface LeaderboardAt {
  server: string
  local: boolean
  name: AutomationsAt['ownerName']
  manages: AutomationsAt['manages']
  member: AutomationsAt['memberKey']
  read: (counter: string, cursor: string | null) => Promise<Leaderboard>
  hide: (hidden: boolean) => Promise<unknown>
  counters: (who: string) => Promise<MemberCounter[]>
  close: () => void
}

export const canSeeLeaderboard = (place: AutomationsPlace) => {
  const site = place.account.store.getState()
  if (place.kind === 'hostedServer')
    return (
      place.server !== 'rchat' &&
      site.settings.automations !== false &&
      !!site.me?.servers.some(s => s.name === place.server) &&
      serverMembersHidden(site, place.server, false) === null
    )
  const state = place.app.useP2p.getState()
  const view = state.servers[place.room]
  return (
    !!state.me &&
    view?.me === 'join' &&
    !!view.memberList &&
    p2pMembersHidden(view, state.me, null, site.settings.member_lists !== false) === null
  )
}

export function leaderboardOf(place: AutomationsPlace): LeaderboardAt {
  const { manages, ownerName: name, memberKey: member } = automationsOf(place)
  const check = () => {
    if (!canSeeLeaderboard(place)) throw new Error('You can’t view members here')
  }
  if (place.kind === 'hostedServer') {
    const { account, server } = place
    const path = { name: server }
    return {
      manages,
      name,
      member,
      local: false,
      server: account.store.getState().servers[server]?.display_name ?? server,
      read: async (counter, cursor) => {
        check()
        return sendTo(account, ask.call(ops.get_leaderboard, { path, query: { counter, cursor } }))
      },
      hide: hidden =>
        sendTo(account, ask.call(ops.set_leaderboard_hidden, { path, body: { hidden } })),
      counters: username =>
        sendTo(account, ask.call(ops.member_counters, { path: { ...path, username } })),
      close: () => account.store.getState().closeDialog(),
    }
  }
  const { app, room } = place
  const { p2pServer } = app
  return {
    manages,
    name,
    member,
    local: true,
    server: app.useP2p.getState().servers[room]?.name ?? 'P2P server',
    read: async (counter, cursor) => {
      check()
      const board = await p2pServer.leaderboard(room, counter, cursor)
      if (!board) throw new Error('Leaderboard unavailable')
      check()
      return board
    },
    hide: hidden => p2pServer.setLeaderboardHidden(room, hidden),
    counters: async ik => (await p2pServer.memberCounters(room, ik)) ?? [],
    close: app.p2p.closeDialog,
  }
}
