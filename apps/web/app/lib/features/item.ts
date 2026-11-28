// One feature switch of the registry (`crates/settings` features), as `registry.gen.ts` lists
// them.

// A level servers or channels have: its choice where a place makes none, and the storage of the
// place's own read as the choice (`profiles_mode`, the guest opt-ins), or null for choices stored
// per place.
export type FeatureLevel = { default: boolean; linked: string | null } | null

// What the feature means in P2P: nothing, the device's own app, parts of others' events, or not
// built for P2P yet.
export type FeatureP2p = 'no' | 'own_app' | 'not_built' | readonly string[]

export interface FeatureItem<K extends string = string> {
  key: K
  label: string
  // The noun a sentence starts with, and whether it takes "are".
  subject: string
  many: boolean
  line: string
  // What off means, shown while it is off.
  off: string | null
  // The env name of its site switch.
  site: string | null
  server: FeatureLevel
  channel: FeatureLevel
  parent: K | null
  // The site level also applies in direct messages.
  dms: boolean
  // A text-only channel turns it off.
  textOnly: boolean
  // The site admin page's group.
  group: string
  // The server and channel pages' group.
  place: string | null
  keywords: readonly string[]
  p2p: FeatureP2p
  // The device's own site switch also governs its own use in P2P rooms and conversations.
  p2pSite: boolean
}
