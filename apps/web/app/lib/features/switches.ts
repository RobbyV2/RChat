// The feature switches of a place as the app uses them: `Switches` holds the states the shared
// rule gives for the place's levels, and only it makes an `On`, the value that says a feature is
// on there. Entry points, own sends and place features take an `On`; an `Off` says which level
// turned the feature off and becomes a refusal.

import { loaded } from '../perms'
import type { MediaSelection } from '../negotiation'
import { offChannel, offServer, offSite, type Refusal } from '../refusal'
import { FEATURES, type FeatureKey } from './registry.gen'
import type { FeatureItem } from './item'
import { featureStates, type FeatureChoices, type FeatureLevels, type OffAt } from './state'

const MINT: unique symbol = Symbol('feature on')

// The decision that feature `K` is on in a place.
export class On<K extends FeatureKey = FeatureKey> {
  readonly #key: K
  constructor(mint: typeof MINT, key: K) {
    if (mint !== MINT) throw new Error('Only switches decide that a feature is on')
    this.#key = key
  }
  get key(): K {
    return this.#key
  }
}

// Where and why a feature is off: its own switch, its parent's, or a text-only channel.
export type Off =
  | { on: false; key: FeatureKey; at: OffAt; why: 'switch' | 'text_only' }
  | { on: false; key: FeatureKey; at: OffAt; why: 'parent'; parent: FeatureKey }

export const isOff = (x: On | Off): x is Off => !(x instanceof On)

const ITEMS = new Map<string, FeatureItem<FeatureKey>>(FEATURES.map(f => [f.key, f]))

export const featureItem = (key: string): FeatureItem<FeatureKey> | undefined => ITEMS.get(key)

const PLACES: Record<OffAt, string> = {
  site: 'on this site',
  server: 'in this server',
  channel: 'in this channel',
}

// "Files are turned off in this server", as the server words its refusal.
export const offText = (key: FeatureKey, at: OffAt): string => {
  const f = ITEMS.get(key)!
  return `${f.subject} ${f.many ? 'are' : 'is'} turned off ${PLACES[at]}`
}

// What a row or a notice says about a feature that is off.
export const offLine = (off: Off): string => {
  if (off.why === 'parent') {
    const p = ITEMS.get(off.parent)!
    return `Off while ${p.subject.toLowerCase()} ${p.many ? 'are' : 'is'} turned off.`
  }
  if (off.why === 'text_only') return 'Off because this channel is text only.'
  return `Turned off ${PLACES[off.at]}.`
}

// The refusal of an own action while a feature is off, in the shape a server sends.
export const offRefusal = (off: Off): Refusal => {
  const text = offText(off.key, off.at)
  if (off.at === 'site') return offSite(off.key, text)
  if (off.at === 'server') return offServer(off.key, text)
  return offChannel(off.key, text)
}

export class Switches {
  static readonly #pending = new Switches(null)
  readonly #states: ReturnType<typeof featureStates> | null
  // A local GIF is an attachment. The site's GIF provider may be absent, while a
  // server or channel can still hide the GIF tab for everyone there.
  readonly localGifs: boolean
  private constructor(levels: FeatureLevels | null) {
    this.#states = levels && featureStates(levels)
    this.localGifs =
      this.#states?.attachments.on === true &&
      levels?.server?.gifs !== false &&
      levels?.channel?.gifs !== false
  }

  // The switches of a place with these levels. Before the shared rules are loaded (a server
  // render) every feature reads as off at the site, so no entry point shows before it is decided.
  static of(levels: FeatureLevels): Switches {
    return loaded() ? new Switches(levels) : Switches.#pending
  }

  on<K extends FeatureKey>(key: K): On<K> | Off {
    const s = this.#states?.[key] ?? { on: false, at: 'site', why: 'switch' }
    if (s.on) return new On(MINT, key)
    return { ...s, key }
  }

  // The feature, for a part an action leaves out while it is off.
  part<K extends FeatureKey>(key: K): On<K> | null {
    const s = this.on(key)
    return s instanceof On ? s : null
  }
}

// Each site switch's choice, from the instance's settings as the client reads them.
export const siteChoices = (settings: object): FeatureChoices => {
  const sent = settings as Record<string, unknown>
  return Object.fromEntries(
    FEATURES.filter(f => f.site !== null && typeof sent[f.key] === 'boolean').map(f => [
      f.key,
      sent[f.key] as boolean,
    ])
  )
}

// The site level of a P2P place: every feature on, except where the device's own site switch
// also governs its own use (`p2pSite`) and the instance has it off. Others' content never
// follows the site.
export const p2pSiteChoices = (own: FeatureChoices | null): FeatureChoices =>
  Object.fromEntries(
    FEATURES.filter(f => f.site !== null).map(f => [
      f.key,
      own !== null && f.p2pSite ? own[f.key] !== false : true,
    ])
  )

// The two independently configurable video sources of a call.
export const callMediaChoices = (switches: Switches): MediaSelection => ({
  cameraAllowed: switches.part('video') !== null,
  screenAllowed: switches.part('screen_share') !== null,
})
