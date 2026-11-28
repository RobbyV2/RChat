// The feature switch rule shared with the server (`crates/settings` features, in the module
// `perms.ready()` loads): whether each feature is on in a place, and which level turned it off.

import { sharedRules } from '../perms'
import { FEATURE_KEYS, FEATURES, type FeatureKey } from './registry.gen'

// A level's choices; a feature it does not name is unset there.
export type FeatureChoices = Partial<Record<string, boolean>>

export interface FeatureLevels {
  site: FeatureChoices
  // Null outside a server (DMs, site pages).
  server: FeatureChoices | null
  // Null outside a channel.
  channel: FeatureChoices | null
  textOnly: boolean
}

export type OffAt = 'site' | 'server' | 'channel'

export type FeatureState =
  | { on: true }
  | { on: false; at: OffAt; why: 'switch' | 'text_only' }
  | { on: false; at: OffAt; why: 'parent'; parent: FeatureKey }

const AT: readonly (OffAt | null)[] = [null, 'site', 'server', 'channel']

const packed = (choices: FeatureChoices | null) =>
  Uint8Array.from(FEATURE_KEYS, key => {
    const on = choices?.[key]
    return on === true ? 1 : on === false ? 2 : 0
  })

const unreadable = () => new Error('The feature rules could not be read')

// Every feature's state in a place with these levels.
export const featureStates = (levels: FeatureLevels): Record<FeatureKey, FeatureState> => {
  const rules = sharedRules()
  if (rules.features_count() !== FEATURE_KEYS.length) throw unreadable()
  const flags = (levels.server ? 1 : 0) | (levels.channel ? 2 : 0) | (levels.textOnly ? 4 : 0)
  const out = rules.features_states(
    packed(levels.site),
    packed(levels.server),
    packed(levels.channel),
    flags
  )
  if (out.length !== FEATURE_KEYS.length) throw unreadable()
  return Object.fromEntries(
    FEATURES.map((f, i): [FeatureKey, FeatureState] => {
      const b = out[i]
      const at = AT[b & 3]
      if (at === null) return [f.key, { on: true }]
      const why = b >> 2
      if (why === 1 && f.parent) return [f.key, { on: false, at, why: 'parent', parent: f.parent }]
      if (why === 2) return [f.key, { on: false, at, why: 'text_only' }]
      if (why === 0) return [f.key, { on: false, at, why: 'switch' }]
      throw unreadable()
    })
  ) as Record<FeatureKey, FeatureState>
}
