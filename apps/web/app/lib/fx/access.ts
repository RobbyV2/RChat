import type { AccountSession } from '../client/session'
import { inDm, isHosted, type Place } from '../place/place'
import { built, type Live } from '../place/live'
import { SEASON_IDS, type SeasonId } from './seasons'

export interface FxPolicy {
  instanceOn: boolean
  allow: 'all' | readonly SeasonId[]
}

// Callers pass null until both responses are available. Older responses with no
// switch or no allow-list keep their documented defaults.
export function fxPolicy(settings: object | null, instance: object | null): FxPolicy {
  if (!settings || !instance) return { instanceOn: false, allow: [] }
  const instanceOn = !('fun_effects' in settings) || settings.fun_effects === true
  if (!('fx' in instance)) return { instanceOn, allow: 'all' }
  const fx = instance.fx
  const values = fx && typeof fx === 'object' && 'seasons' in fx ? fx.seasons : null
  const allow =
    values === 'all'
      ? 'all'
      : Array.isArray(values) && values.length <= 128
        ? SEASON_IDS.filter(id => values.includes(id))
        : []
  return { instanceOn, allow }
}

export function accountPolicy(account: AccountSession, loaded: Live<boolean>): Live<FxPolicy> {
  const { store } = account
  const get = built(
    () => [loaded.get() ? store.getState().settings : null, store.getState().instance] as const,
    ([settings, info]) => fxPolicy(settings, info)
  )
  return {
    get,
    subscribe(fn) {
      let before = get()
      const update = () => {
        const next = get()
        if (next === before) return
        before = next
        fn()
      }
      const offReady = loaded.subscribe(update)
      const offStore = store.subscribe(update)
      return () => {
        offReady()
        offStore()
      }
    },
  }
}

export function placeEffects(place: Place): Live<boolean> {
  if (isHosted(place)) {
    const { store } = place.account
    return {
      get: () => {
        if (inDm(place)) return true
        const server = store.getState().servers[place.server]
        return !!server && (!('fun_effects' in server) || server.fun_effects === true)
      },
      subscribe: store.subscribe,
    }
  }
  const { app } = place
  const identity = app.useP2p.getState().me
  return {
    get: () => {
      const state = app.useP2p.getState()
      if (!identity || !app.isCurrent() || state.me !== identity) return false
      if (inDm(place)) return true
      const room = state.servers[place.room]
      return !!room && !room.awaitingAcl && (!('fun' in room) || room.fun !== false)
    },
    subscribe: app.useP2p.subscribe,
  }
}
