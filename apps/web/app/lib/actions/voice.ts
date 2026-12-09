// How a DM call connects: the menu of the call buttons' chevrons.

import { P2P_IP_HINT, ROUTE_LABEL, p2pCallable, recentlyFailed, routeFor } from '../call_choice'
import { relayOnly } from '../ice'
import { displayHost, hostOf, manualRelays, ownTurn } from '../relays'
import type { RChatState } from '../store_types'
import type { DmSummary } from '../types'
import type { Action, ActionCtx } from './types'
import { hostedSwitches, roomSwitches } from '../place/features'
import { notAName } from '../names'

// Whether a call with the DM's other person can go direct (P2P) now.
export const p2pCallOk = (s: RChatState, dm: DmSummary) =>
  p2pCallable({
    guest: s.guest,
    signedIn: s.me !== null,
    p2pOn: s.settings.p2p_attachments,
    selfDm: dm.is_self,
    failed: recentlyFailed(s.p2pCallFailed[dm.id]),
  })

// A direct call shows your IP to the other person unless every path goes through a relay.
export const hidesIp = (s: RChatState) =>
  relayOnly(s.instance?.ice, s.iceHelpers, s.iceRelay, ownTurn(s.relayPrefs))

// How a call from a call button's chevron may connect: a hosted DM's through the server or
// direct, a P2P contact's always direct.
interface CallAt {
  // Through the server, with whether that is the route chosen now; null where calls never do.
  server: { chosen: boolean; start(): void } | null
  // Direct (P2P), through `relay` for this call only when one is named; null while it can't.
  direct: { chosen: boolean; start(relay?: string): void } | null
}

const callOf = (ctx: ActionCtx): CallAt | null => {
  const { s, target, identity } = ctx
  if (target.kind === 'call') {
    if (!s.canStartCall(target.dm.id)) return null
    if (target.video && !hostedSwitches(s, null).part('video')) return null
    const { dm, video } = target
    const ok = p2pCallOk(s, dm)
    const route = routeFor(s.callRoute, ok)
    return {
      server: {
        chosen: route === 'server',
        start: () => {
          s.setCallRoute('server')
          void s.startCall(dm.id, video)
        },
      },
      direct: ok
        ? {
            chosen: route === 'p2p',
            start: relay => {
              s.setCallRoute('p2p')
              void s.startP2pCall(dm.id, video, relay)
            },
          }
        : null,
    }
  }
  if (target.kind === 'p2p_call' && identity) {
    if (target.video && !roomSwitches(null, s.settings).part('video')) return null
    const { peer, video } = target
    return {
      server: null,
      direct: { chosen: true, start: relay => void identity.p2pCall.start(peer, video, relay) },
    }
  }
  return null
}

const onCall = { scope: 'voice', targets: ['call', 'p2p_call'] } as const

export const voiceActions: Action[] = [
  {
    id: 'call_route_server',
    title: 'Call through the server',
    label: () => notAName(ROUTE_LABEL.server),
    ...onCall,
    order: 100,
    radio: true,
    checked: ctx => callOf(ctx)?.server?.chosen === true,
    available: ctx => !!callOf(ctx)?.server,
    run: ctx => callOf(ctx)?.server?.start(),
  },
  {
    id: 'call_route_p2p',
    title: 'Call direct (P2P)',
    label: () => notAName(ROUTE_LABEL.p2p),
    ...onCall,
    order: 110,
    radio: true,
    wrap: true,
    subtitle: ({ s }) => (hidesIp(s) ? undefined : P2P_IP_HINT),
    checked: ctx => callOf(ctx)?.direct?.chosen === true,
    available: ctx => !!callOf(ctx)?.direct,
    run: ctx => callOf(ctx)?.direct?.start(),
  },
  {
    // A direct call through one of your relays, for this call only: the default for files and
    // calls stays the one in Settings.
    id: 'call_route_relay',
    title: 'Call direct through a relay',
    ...onCall,
    order: 120,
    available: ctx => !!callOf(ctx)?.direct,
    expand: ({ s }) =>
      manualRelays(s.relayPrefs).map(r => ({
        key: r.url,
        label: notAName(`Direct through ${displayHost(hostOf(r.url) ?? r.url)}`),
        wrap: true,
        args: { relay: r.url },
      })),
    run: (ctx, { relay }) => {
      if (relay) callOf(ctx)?.direct?.start(relay)
    },
  },
]
