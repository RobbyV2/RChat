import { defineSetting, versioned, type SettingPlace } from '../settings'
import { arr, obj, str, type Infer } from '../schema'
import type { Recent } from '../home'

const MAX_SAVED = 1000
const ids = arr(str({ min: 1, max: 200 }), { max: MAX_SAVED }).refine(
  values => new Set(values).size === values.length,
  'unique servers'
)
const choices = obj({ pinned: ids, hidden: ids }).refine(value => {
  const pinned = new Set(value.pinned)
  return value.hidden.every(id => !pinned.has(id))
}, 'a server is pinned or hidden')

export type Preferences = Infer<typeof choices>
export type Mark = keyof Preferences
export const defaults: Preferences = { pinned: [], hidden: [] }
export const browserSetting = defineSetting<Preferences, [string, string | null]>({
  scope: 'account',
  key: (owner, local) => 'rchat_server_browser:' + JSON.stringify([owner, local]),
  ...versioned(1, choices, value => value, defaults),
})

export function setMark(old: Preferences, id: string, mark: Mark, on: boolean): Preferences | null {
  const next = {
    pinned: old.pinned.filter(key => key !== id || (!on && mark !== 'pinned')),
    hidden: old.hidden.filter(key => key !== id || (!on && mark !== 'hidden')),
  }
  if (on) next[mark].push(id)
  const saved = choices.parse(next)
  return saved.ok ? saved.value : null
}

export function preferences(place: SettingPlace, username: string, local: string | null) {
  const read = () => browserSetting.read(place, username, local)
  let saved = read()
  return {
    get: () => saved,
    key: browserSetting.key(place, username, local),
    reload() {
      saved = read()
    },
    change(id: string, mark: Mark, on: boolean) {
      const next = setMark(read(), id, mark, on)
      if (!next) return 'Remove another server from this list first.'
      if (!browserSetting.write(place, next, username, local))
        return 'This device could not save the change.'
      saved = next
      return null
    },
  }
}

export function visits(recents: readonly Recent[], local: string | null) {
  const last = new Map<string, number>()
  for (const recent of recents) {
    const id =
      recent.kind === 'channel' && local === null
        ? recent.server
        : recent.kind === 'p2p' && recent.ch && (recent.local ?? 'main') === local
          ? recent.room
          : null
    if (id && (last.get(id) ?? -1) < recent.at) last.set(id, recent.at)
  }
  return last
}
