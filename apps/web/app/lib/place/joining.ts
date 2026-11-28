import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { inviteUrl } from '../invite'
import type { JoinMode } from '../join_modes'
import type { P2pApp } from '../p2p/app/runtime'
import { viewCan } from '../p2p/roles'
import type { LetIn } from '../p2p/server'
import { P } from '../p2p/state'
import { myPerms } from '../selectors'
import { Perm, hasPerm } from '../types'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'

// How people join a server or a room: its join mode, who may change it, the link people join
// with, and on P2P whether this account's devices let in people who come with it.

export interface JoiningState {
  ready: boolean
  mode: JoinMode
  side: 'hosted' | 'p2p'
  canSet: boolean
  // A password is set already (switching to `password` needs none then).
  hasPassword: boolean
  // What people join with in this mode; null where it takes an invite.
  link: string | null
  // P2P: this account's choice for letting people in; null on hosted servers.
  letIn: LetIn | null
  // What `auto` comes to here.
  letsInByDefault: boolean
}

export interface Joining {
  state: Live<JoiningState>
  // A refusal's text, or null once it is set.
  set: (mode: JoinMode, password?: string) => Promise<string | null>
  setLetIn: (on: LetIn) => void
}

const WAITING: JoiningState = {
  ready: false,
  mode: 'invite',
  side: 'hosted',
  canSet: false,
  hasPassword: false,
  link: null,
  letIn: null,
  letsInByDefault: false,
}

const errorOf = (e: unknown) =>
  e instanceof Error && e.message ? e.message : "Couldn't change how people join."

const hosted = (account: AccountSession, server: string): Joining => {
  const { store } = account
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [s.servers[server], myPerms(s, server)] as const
      },
      ([detail, perms]): JoiningState =>
        detail === undefined
          ? WAITING
          : {
              ready: true,
              mode: detail.join_mode,
              side: 'hosted',
              canSet: server !== 'rchat' && hasPerm(perms, Perm.ManageServer),
              hasPassword: detail.join_mode === 'password',
              link:
                detail.join_mode === 'name' || detail.join_mode === 'password'
                  ? inviteUrl(server, null, account.shareOrigin)
                  : null,
              letIn: null,
              letsInByDefault: false,
            }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => store.subscribe(changed),
    },
    set: async (mode, password) => {
      try {
        await sendTo(
          account,
          ask.updateServer(server, { join: mode, ...(password ? { password } : {}) })
        )
        return null
      } catch (e) {
        return errorOf(e)
      }
    },
    setLetIn: () => {},
  }
}

const peer = (app: P2pApp, room: string): Joining => {
  const { useP2p, p2pServer } = app
  let link: { mode: JoinMode; text: string | null } | null = null
  const heard = new Set<() => void>()
  const tell = () => {
    for (const changed of heard) changed()
  }
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        return [s.servers[room], s.me, link, p2pServer.letIn()] as const
      },
      ([v, me, made, letIn]): JoiningState => {
        if (!v) return WAITING
        const mode = v.join.mode
        if (made?.mode !== mode && (mode === 'name' || mode === 'password'))
          void p2pServer.linkText(room).then(text => {
            link = { mode, text }
            tell()
          })
        return {
          ready: true,
          mode,
          side: 'p2p',
          canSet: viewCan(v, P.ManageServer),
          hasPassword: v.join.pw !== null,
          link: made?.mode === mode ? made.text : null,
          letIn,
          letsInByDefault: v.owners.includes(me ?? '') || viewCan(v, P.ManageServer),
        }
      }
    )
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        heard.add(changed)
        const stop = useP2p.subscribe(changed)
        return () => {
          heard.delete(changed)
          stop()
        }
      },
    },
    set: async (mode, password) => {
      try {
        await p2pServer.setJoinMode(room, mode, password)
        return null
      } catch (e) {
        return errorOf(e)
      }
    },
    setLetIn: on => {
      p2pServer.setLetIn(on)
      tell()
    },
  }
}

// How people join a server or a room.
export const joining = defineFeature<Joining>('joining', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
