import type { AccountSession } from '../client/session'
import { loaded } from '../perms'
import type { P2pApp } from '../p2p/app/runtime'
import { placePresence, type Showing, type StatusChoice } from '../place_presence'
import { defineFeature, notInDms } from './feature'
import { membersCanHide, roomSwitches } from './features'
import { built, type Live } from './live'

// How a server or a room shows you while you are connected: your choice there, what the default
// comes to, and whether the place shows everyone connected whatever they chose.

export interface StatusState {
  ready: boolean
  choice: StatusChoice
  // The place shows every connected member: the choice waits until it lets members appear
  // offline again.
  forced: boolean
  // The account's Appear offline setting, which `default` follows.
  appearOffline: boolean
  showing: Showing
  // Whether you show online here while connected.
  shown: boolean
}

export interface Status {
  state: Live<StatusState>
  // A refusal's text, or null once it is set.
  set: (choice: StatusChoice) => Promise<string | null>
}

const WAITING: StatusState = {
  ready: false,
  choice: 'default',
  forced: false,
  appearOffline: false,
  showing: 'account',
  shown: true,
}

const stateOf = (canHide: boolean, choice: StatusChoice, appearOffline: boolean): StatusState =>
  loaded()
    ? {
        ready: true,
        choice,
        forced: !canHide,
        appearOffline,
        ...placePresence(canHide, choice, appearOffline),
      }
    : WAITING

const hosted = (account: AccountSession, server: string): Status => {
  const { store } = account
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          !s.guest && s.me?.servers.some(x => x.name === server) === true,
          membersCanHide(s, server),
          s.presenceChoices[server] ?? 'default',
          s.me?.appear_offline === true,
        ] as const
      },
      ([member, canHide, choice, appearOffline]): StatusState =>
        member ? stateOf(canHide, choice, appearOffline) : WAITING
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    set: choice => store.getState().setPresenceChoice(server, choice),
  }
}

const peer = (app: P2pApp, room: string): Status => {
  const { useP2p, p2pServer, owner } = app
  const heard = new Set<() => void>()
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        const site = initial ? owner.store.getInitialState() : owner.store.getState()
        const v = s.servers[room]
        return [
          v?.me === 'join',
          roomSwitches(v, site.settings).part('appear_offline') !== null,
          p2pServer.statusChoice(room),
          site.me?.appear_offline === true,
        ] as const
      },
      ([member, canHide, choice, appearOffline]): StatusState =>
        member ? stateOf(canHide, choice, appearOffline) : WAITING
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        heard.add(changed)
        const stop = useP2p.subscribe(changed)
        const stopSite = owner.store.subscribe(changed)
        return () => {
          heard.delete(changed)
          stop()
          stopSite()
        }
      },
    },
    set: choice => {
      p2pServer.setStatusChoice(room, choice)
      for (const changed of heard) changed()
      return Promise.resolve(null)
    },
  }
}

// How this server shows you while you are connected.
export const status = defineFeature<Status>('status', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
