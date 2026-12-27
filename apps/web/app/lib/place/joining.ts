import { ask, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { inviteUrl } from '../invite'
import { joinListable, type JoinMode } from '../join_modes'
import type { P2pApp } from '../p2p/app/runtime'
import { viewCan } from '../p2p/roles'
import type { LetIn } from '../p2p/server'
import { EVERYONE } from '../p2p/acl/rules'
import { P } from '../p2p/state'
import { myPerms } from '../selectors'
import { confirmReuse } from '../passwords'
import { Perm, hasPerm } from '../types'
import { defineFeature, notInDms } from './feature'
import { built, type Live } from './live'
import { ops } from '../api/gen'

// How people join a server or a room: its join mode, who may change it, the link people join
// with, whether server search lists it, and on P2P whether this account's devices let in people
// who come with the link.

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
  // Listed in the instance's server search (on P2P, by this account's devices while they let
  // people in).
  listed: boolean
  // Listing is on here, the mode can be listed, and we may change it.
  canList: boolean
  // Everyone may make invite links (@everyone holds Create invites, on P2P Invite); null when
  // we may not change what @everyone holds.
  everyoneInvites: boolean | null
}

export interface Joining {
  state: Live<JoiningState>
  // A refusal's text, or null once it is set.
  set: (mode: JoinMode, password?: string) => Promise<string | null>
  setLetIn: (on: LetIn) => void
  setListed: (on: boolean) => Promise<string | null>
  setEveryoneInvites: (on: boolean) => Promise<string | null>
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
  listed: false,
  canList: false,
  everyoneInvites: null,
}

const errorOf = (e: unknown) =>
  e instanceof Error && e.message ? e.message : "Couldn't change how people join."

const hosted = (account: AccountSession, server: string): Joining => {
  const { store } = account
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [s.servers[server], myPerms(s, server), s.settings.server_search] as const
      },
      ([detail, perms, search]): JoiningState => {
        if (detail === undefined) return WAITING
        const canSet = server !== 'rchat' && hasPerm(perms, Perm.ManageServer)
        return {
          ready: true,
          mode: detail.join_mode,
          side: 'hosted',
          canSet,
          hasPassword: detail.join_mode === 'password',
          link:
            detail.join_mode === 'name' || detail.join_mode === 'password'
              ? inviteUrl(server, null, account.shareOrigin)
              : null,
          letIn: null,
          letsInByDefault: false,
          listed: detail.listed,
          canList: canSet && search !== false && joinListable(detail.join_mode),
          everyoneInvites:
            server !== 'rchat' && hasPerm(perms, Perm.ManageRoles)
              ? hasPerm(detail.everyone_perms, Perm.CreateInvites)
              : null,
        }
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
        const updated = await confirmReuse(store.getState().askConfirm, reuse_id =>
          sendTo(
            account,
            ask.call(ops.update_server, {
              path: { name: server },
              body: { join: mode, ...(password ? { password, reuse_id } : {}) },
            })
          )
        )
        return updated === null ? 'The password was left unchanged.' : null
      } catch (e) {
        return errorOf(e)
      }
    },
    setLetIn: () => {},
    setListed: async on => {
      try {
        await sendTo(
          account,
          ask.call(ops.update_server, { path: { name: server }, body: { listed: on } })
        )
        return null
      } catch (e) {
        return errorOf(e)
      }
    },
    setEveryoneInvites: async on => {
      try {
        await sendTo(
          account,
          ask.call(ops.set_everyone_perms, {
            path: { name: server },
            body: { perms: on ? Perm.CreateInvites : 0n, mask: Perm.CreateInvites },
          })
        )
        return null
      } catch (e) {
        return errorOf(e)
      }
    },
  }
}

const peer = (app: P2pApp, room: string): Joining => {
  const { useP2p, p2pServer, owner } = app
  let link: { mode: JoinMode; text: string | null } | null = null
  const heard = new Set<() => void>()
  const tell = () => {
    for (const changed of heard) changed()
  }
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        const site = (initial ? owner.store.getInitialState() : owner.store.getState()).settings
        const listings = site.p2p && site.p2p_listings && site.server_search !== false
        return [s.servers[room], s.me, link, p2pServer.letIn(), listings] as const
      },
      ([v, me, made, letIn, listings]): JoiningState => {
        if (!v) return WAITING
        const mode = v.join.mode
        if (made?.mode !== mode && (mode === 'name' || mode === 'password'))
          void p2pServer.linkText(room).then(text => {
            link = { mode, text }
            tell()
          })
        const canSet = viewCan(v, P.ManageServer)
        return {
          ready: true,
          mode,
          side: 'p2p',
          canSet,
          hasPassword: v.join.pw !== null,
          link: made?.mode === mode ? made.text : null,
          letIn,
          letsInByDefault: v.owners.includes(me ?? '') || canSet,
          listed: v.join.listed,
          canList: canSet && listings && joinListable(mode),
          everyoneInvites: viewCan(v, P.ManageRoles) ? (v.everyone & P.Invite) !== 0 : null,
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
        const stopSite = owner.store.subscribe(changed)
        return () => {
          heard.delete(changed)
          stop()
          stopSite()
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
    setEveryoneInvites: async on => {
      await p2pServer.setRoleBit(room, EVERYONE, P.Invite, on)
      return null
    },
    setListed: async on => {
      const v = useP2p.getState().servers[room]
      if (!v) return "Couldn't change how people join."
      try {
        await p2pServer.setJoinMode(room, v.join.mode, undefined, on)
        return null
      } catch (e) {
        return errorOf(e)
      }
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
