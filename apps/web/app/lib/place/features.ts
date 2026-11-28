import { operation, sendTo } from '../asks'
import { ops } from '../api/gen'
import type { AccountSession } from '../client/session'
import { FEATURES, PLACE_GROUPS, type FeatureKey } from '../features/registry.gen'
import type { FeatureItem } from '../features/item'
import type { FeatureChoices } from '../features/state'
import {
  Switches,
  isOff,
  offLine,
  offText,
  p2pSiteChoices,
  siteChoices,
} from '../features/switches'
import type { RChatState } from '../store_types'
import type { P2pApp } from '../p2p/app/runtime'
import { viewCan } from '../p2p/roles'
import type { ServerView } from '../p2p/server/types'
import { P } from '../p2p/state'
import { loaded } from '../perms'
import { hasPerm, Perm } from '../perm_bits'
import { serverAdminPerms } from '../selectors'
import { errorText } from '../slices/ctx'
import { defineFeature } from './feature'
import { built, type Live } from './live'

// One feature's row on a place's Features page.
export interface FeatureRow {
  key: FeatureKey
  label: string
  line: string
  // The switch as this place has it: its own choice, or the default.
  on: boolean
  // Why it is off whatever this place chooses (a level above, or its parent); the switch shows
  // off and cannot change.
  above: string | null
  // What off means, while this place has it off.
  off: string | null
}

export interface FeatureGroup {
  key: string
  label: string
  rows: FeatureRow[]
}

export interface FeaturesPage {
  ready: boolean
  // Whether the reader may change the place's choices; `locked` says why not.
  editable: boolean
  locked: string
  groups: FeatureGroup[]
}

export interface PlaceFeatures {
  // The place's switches, for its entry points and own actions.
  switches: Live<Switches>
  // The place's own choices; null where it has none to make (DMs).
  page: Live<FeaturesPage> | null
  // Turns a feature on or off here; the text of what went wrong, or null.
  set: (key: FeatureKey, on: boolean) => Promise<string | null>
}

const LOCKED = 'Only members with Manage server can change this.'
const NOT_HERE = 'Not available in direct messages'

const WAITING: FeaturesPage = { ready: false, editable: false, locked: LOCKED, groups: [] }

const choicesOf = (list: readonly { key: string; on: boolean }[] | null | undefined) =>
  Object.fromEntries((list ?? []).map(c => [c.key, c.on])) as FeatureChoices

// All channel rows in the same place share a decision until its settings change. The store
// replaces settings and server objects on updates, so old decisions leave with those objects.
const NO_SERVER = {}
const WAITING_SERVER = {}
const placeCache = () => {
  const cache = new WeakMap<object, WeakMap<object, Switches>>()
  return (settings: object, place: object, read: () => Switches): Switches => {
    if (!loaded()) return read()
    let places = cache.get(settings)
    if (!places) cache.set(settings, (places = new WeakMap()))
    let switches = places.get(place)
    if (!switches) places.set(place, (switches = read()))
    return switches
  }
}
const hostedCache = placeCache()
const peerCache = placeCache()

// The switches of a hosted server (or, with no server, of the site alone) in an account's store.
export const hostedSwitches = (s: RChatState, server: string | null): Switches => {
  const detail = server === null ? undefined : s.servers[server]
  return hostedCache(s.settings, server === null ? NO_SERVER : (detail ?? WAITING_SERVER), () =>
    Switches.of({
      site: siteChoices(s.settings),
      server: server === null ? null : choicesOf(detail?.features),
      channel: null,
      textOnly: false,
    })
  )
}

// A room on this device follows its register and the site settings that govern P2P.
export const roomSwitches = (v: ServerView | undefined | null, settings: object): Switches =>
  peerCache(settings, v === null ? NO_SERVER : (v ?? WAITING_SERVER), () =>
    Switches.of({
      site: p2pSiteChoices(siteChoices(settings)),
      server: v === null ? null : v ? roomChoices(v) : {},
      channel: null,
      textOnly: false,
    })
  )

// The line of a feature that is off here, for a control that shows why; null while it is on.
export const offHere = (switches: Switches, key: FeatureKey): string | null => {
  const s = switches.on(key)
  return isOff(s) ? `${offText(s.key, s.at)}.` : null
}

// The rows of the features `shown` takes, grouped as the registry groups them.
const pageOf = (
  shown: (f: FeatureItem<FeatureKey>) => boolean,
  own: FeatureChoices,
  switches: Switches,
  editable: boolean
): FeaturesPage => {
  const rows = FEATURES.filter(f => f.server !== null && shown(f)).map((f): FeatureRow => {
    const on = own[f.key] ?? f.server!.default
    const state = switches.on(f.key)
    const above =
      isOff(state) && (state.at === 'site' || state.why === 'parent') ? offLine(state) : null
    return {
      key: f.key,
      label: f.label,
      line: f.line,
      on: above === null && on,
      above,
      off: above === null && !on ? f.off : null,
    }
  })
  const groups = PLACE_GROUPS.map(g => ({
    key: g.key,
    label: g.label,
    rows: rows.filter(r => FEATURES.find(f => f.key === r.key)?.place === g.key),
  })).filter(g => g.rows.length > 0)
  return { ready: true, editable, locked: LOCKED, groups }
}

const failed = (change: Promise<unknown>) =>
  change.then(
    () => null,
    (e: unknown) => errorText(e)
  )

const hosted = (account: AccountSession, server: string | null): PlaceFeatures => {
  const { store } = account
  const parts = (initial: boolean) => () => {
    const s = initial ? store.getInitialState() : store.getState()
    const detail = server === null ? undefined : s.servers[server]
    return [s.settings, detail, server === null ? 0n : serverAdminPerms(s, server)] as const
  }
  const switchesOf = (initial: boolean) =>
    built(parts(initial), () =>
      hostedSwitches(initial ? store.getInitialState() : store.getState(), server)
    )
  const pageAt = (initial: boolean) =>
    built(parts(initial), ([, detail, perms]): FeaturesPage => {
      if (!detail || server === null) return WAITING
      const s = initial ? store.getInitialState() : store.getState()
      return pageOf(
        () => true,
        choicesOf(detail.features),
        hostedSwitches(s, server),
        hasPerm(perms, Perm.ManageServer)
      )
    })
  const subscribe = (changed: () => void) => store.subscribe(changed)
  return {
    switches: { get: switchesOf(false), initial: switchesOf(true), subscribe },
    page: server === null ? null : { get: pageAt(false), initial: pageAt(true), subscribe },
    set: (key, on) =>
      server === null
        ? Promise.resolve(NOT_HERE)
        : failed(
            sendTo(
              account,
              operation(ops.update_server_features, {
                path: { name: server },
                body: { features: { [key]: on } },
              })
            )
          ),
  }
}

// A room's own choices: its `features` register, and its profiles mode for server profiles.
const roomChoices = (v: ServerView): FeatureChoices => ({
  ...v.features,
  server_profiles: v.profiles !== 'off',
  member_lists: v.memberList?.hide !== true,
})

// What a P2P room has of a feature: one P2P has, with a room level.
const inRooms = (f: FeatureItem<FeatureKey>) => f.p2p === 'own_app' || Array.isArray(f.p2p)

const peer = (app: P2pApp, room: string | null): PlaceFeatures => {
  const { useP2p, p2pServer } = app
  const site = app.owner.store
  const parts = (initial: boolean) => () =>
    [
      room === null
        ? undefined
        : (initial ? useP2p.getInitialState() : useP2p.getState()).servers[room],
      (initial ? site.getInitialState() : site.getState()).settings,
    ] as const
  const switchesOf = (initial: boolean) =>
    built(parts(initial), ([v, settings]) => roomSwitches(room === null ? null : v, settings))
  const pageAt = (initial: boolean) =>
    built(parts(initial), ([v, settings]): FeaturesPage => {
      if (!v) return WAITING
      return pageOf(inRooms, roomChoices(v), roomSwitches(v, settings), viewCan(v, P.ManageServer))
    })
  const subscribe = (changed: () => void) => {
    const stops = [useP2p.subscribe(changed), site.subscribe(changed)]
    return () => stops.forEach(stop => stop())
  }
  return {
    switches: { get: switchesOf(false), initial: switchesOf(true), subscribe },
    page: room === null ? null : { get: pageAt(false), initial: pageAt(true), subscribe },
    set: (key, on) => {
      if (room === null) return Promise.resolve(NOT_HERE)
      if (key === 'member_lists') return failed(p2pServer.setMemberList(room, { hide: !on }))
      if (key === 'server_profiles')
        return failed(p2pServer.setProfileMode(room, on ? 'all' : 'off'))
      return failed(p2pServer.setFeatures(room, { [key]: on }))
    },
  }
}

// Which features are on in a place, and the place's own choices: a server's or a room's page,
// and the site's switches alone in DMs.
export const features = defineFeature<PlaceFeatures>('features', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: place => hosted(place.account, null),
  p2pDm: place => peer(place.app, null),
})
