import { ask, sendTo } from '../../asks'
import { time } from '../../platform/time'
import { VerifiedBridge } from '../bridge_label'
import type { IdentityScope, P2pParts } from './scope'
import { ops } from '../../api/gen'

// The bridge of this device's instance: what the instance says about it, checked against the
// instance's own keys, and publishing a P2P server through it. A member shows as the bridge, and
// connections to it go through the instance, only while a checked statement is held here.

export const NO_BRIDGE_TEXT = 'This site has no bridge right now'
export const PUBLISH_FAILED_TEXT = "Couldn't publish this server. Try again later."

// How long an invite made for the bridge lasts, and how often the instance is asked about its
// bridge again.
const CODE_MS = 10 * 60_000
const ASK_MS = 10 * 60_000
const FRESH_MS = 6 * 60 * 60_000

export function createBridgePart(
  parts: Pick<P2pParts, 'store' | 'badge' | 'calls'>,
  scope: IdentityScope
) {
  const state = parts.store
  const { useP2p } = state
  let known: VerifiedBridge | null = null
  let checkedAt = -Infinity
  let asking: Promise<VerifiedBridge | null> | null = null

  const host = () => scope.owner.conn.info?.host ?? scope.owner.conn.host

  const offered = () => {
    const s = scope.owner.store.getState()
    return !s.guest && s.me !== null && s.settings.p2p !== false && s.settings.widget_bridge
  }

  const keep = (bridge: VerifiedBridge | null, full: boolean) => {
    known = bridge
    const now = bridge ? { ik: bridge.ik, host: bridge.host, full } : null
    const had = useP2p.getState().bridge
    if (JSON.stringify(had) !== JSON.stringify(now)) useP2p.setState({ bridge: now })
  }

  const load = async () => {
    if (!offered()) {
      keep(null, false)
      return null
    }
    try {
      const card = await sendTo(scope.owner, ask.bridgeCard())
      const bridge = await VerifiedBridge.of(card.proof, {
        host: host(),
        allowLocal: parts.badge.badgeLocal,
      })
      if (!scope.current()) return null
      const named = bridge !== null && bridge.ik === card.ik && bridge.peer === card.peer
      keep(named ? bridge : null, card.full)
      checkedAt = time().now()
    } catch {
      if (scope.current()) keep(null, false)
    }
    return known
  }

  // Asks the instance about its bridge; one request at a time.
  const refresh = () =>
    (asking ??= load().finally(() => {
      asking = null
    }))

  const live = () => (known !== null && known.until > time().now() ? known : null)

  const stopAsking = time().every(ASK_MS, () => {
    if (!scope.current() || !offered()) return
    if (live() === null || time().now() - checkedAt > FRESH_MS) void refresh()
  })
  scope.onDispose(stopAsking)
  scope.onReset(() => keep(null, false))

  const p2pBridge = {
    refresh,

    // Publishes `room` on this instance: the room lists the bridge, and the bridge joins with an
    // invite made here. Null when it did, else what to tell the user.
    async publish(room: string): Promise<string | null> {
      const sv = state.servers
      if (!sv) return parts.calls.ELSEWHERE_TEXT
      const bridge = await refresh()
      if (!bridge) return NO_BRIDGE_TEXT
      try {
        await sv.emitter.setVisitors(room, { publish: bridge.ik })
        const code = await sv.issueCode(room, CODE_MS, 'Widget bridge', { max: 1 })
        await sendTo(scope.owner, ask.call(ops.bridge_join, { body: { code }, timeoutMs: 90_000 }))
        void refresh()
        return null
      } catch (e) {
        await sv.emitter.setVisitors(room, { unpublish: bridge.ik }).catch(() => {})
        return e instanceof Error && e.message ? e.message : PUBLISH_FAILED_TEXT
      }
    },

    // Takes this instance's bridge off the room's list; the bridge then leaves and forgets it.
    async unpublish(room: string): Promise<string | null> {
      const sv = state.servers
      const bridge = live()
      if (!sv) return parts.calls.ELSEWHERE_TEXT
      if (!bridge) return NO_BRIDGE_TEXT
      try {
        await sv.emitter.setVisitors(room, { unpublish: bridge.ik })
        return null
      } catch (e) {
        return e instanceof Error && e.message ? e.message : PUBLISH_FAILED_TEXT
      }
    },

    // The public address of `room` on this instance, or null while it is not published here.
    async publicLink(room: string): Promise<string | null> {
      try {
        const publication = await sendTo(
          scope.owner,
          ask.call(ops.bridge_publication, { path: { room } })
        )
        return `${scope.owner.conn.origin}/room/${publication.id}`
      } catch {
        return null
      }
    },
  }

  return {
    p2pBridge,
    // The peer ids reached through the instance's pipe relay.
    bridgePeers: (): ReadonlySet<string> => {
      const bridge = live()
      return new Set(bridge ? [bridge.peer] : [])
    },
    // What a member is called when it is this instance's bridge; null for everyone else.
    bridgeTitle: (ik: string) => {
      const bridge = live()
      return bridge && bridge.ik === ik ? bridge.label : null
    },
  }
}
