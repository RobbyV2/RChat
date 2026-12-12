import type { AccountSession } from '../client/session'
import type { DeviceStore } from '../platform/device_store'
import { jsonObject, jsonOr } from '../schema'
import type { MotionChoice } from './gate'
import {
  FX_SENT_KEY,
  FX_STREAKS_KEY,
  countSent,
  createOnce,
  noteDm,
  parseSent,
  parseStreaks,
  sentValue,
  streakShown,
  streaksValue,
} from './moments'
import { FX_KEY, fxShared, fxValue, importFxShared, parseFxPrefs, type FxPrefs } from './prefs'

// Keep the complete origin as well as the account key. Two self-hosted instances can
// have the same authority, or reuse the same default slot at different times.
export function openFxAccount(
  account: AccountSession,
  store: DeviceStore,
  changed: () => void,
  activity = changed
) {
  const { origin } = account.conn
  const owner = account.store.getState().me?.username ?? null
  const session = account.lifetime.sessionMark()
  const key = (name: string) => account.keys.local(`${name}@${origin}`)
  const prefsKey = key(FX_KEY)
  const sentKey = key(FX_SENT_KEY)
  const streakKey = key(FX_STREAKS_KEY)
  const dailyKey = key('fx_once')
  let closed = false
  const current = () =>
    !closed &&
    !session.aborted &&
    account.conn.origin === origin &&
    (account.store.getState().me?.username ?? null) === owner &&
    key(FX_KEY) === prefsKey
  const read = (name: string, limit: number) => {
    const raw = store.read(name)
    return raw && raw.length <= limit ? raw : null
  }
  const readPrefs = () => parseFxPrefs(read(prefsKey, 4096))
  let prefs = readPrefs()
  let streaks: ReturnType<typeof parseStreaks> | null = null
  let daily: ReturnType<typeof createOnce> | null = null
  let durable = true
  const write = (value: FxPrefs) => {
    if (!current()) return false
    prefs = parseFxPrefs(fxValue(owner === null ? { ...value, birthday: null } : value))
    durable = store.write(prefsKey, fxValue(prefs))
    changed()
    return durable
  }
  const offPrefs = store.watch?.(prefsKey, () => {
    if (!current()) return
    prefs = readPrefs()
    durable = true
    changed()
  })
  const offStreaks = store.watch?.(streakKey, () => {
    if (!current()) return
    streaks = null
    activity()
  })
  const offDaily = store.watch?.(dailyKey, () => {
    daily = null
  })
  const history = () => (streaks ??= parseStreaks(read(streakKey, 256 * 1024)))
  const member = () => current() && owner !== null && !account.store.getState().guest
  return {
    account,
    current,
    member,
    session,
    prefs: () => prefs,
    durable: () => durable,
    change: (patch: Partial<Omit<FxPrefs, 'v'>>) => write({ ...prefs, ...patch }),
    shared: () => fxShared(prefs),
    importShared: (value: unknown) => write(importFxShared(prefs, value)),
    motion: (motion: MotionChoice) => {
      if (!current()) return
      const state = account.store.getState()
      state.setAnim({ ...state.anim, motion })
    },
    once(name: string, day: number, play: () => boolean) {
      if (!current() || !prefs.on) return false
      daily ??= createOnce(member() ? jsonOr(read(dailyKey, 256 * 1024), jsonObject, null) : null)
      if (!daily.first(name, day, play)) return false
      if (member()) store.write(dailyKey, JSON.stringify(daily))
      return true
    },
    countSent() {
      if (!member() || !prefs.on || !prefs.moments) return null
      const { tally, milestone } = countSent(parseSent(read(sentKey, 96)))
      return store.write(sentKey, sentValue(tally)) ? milestone : null
    },
    noteDm(room: string, who: 'me' | 'them', day: number) {
      if (!member() || !prefs.on || !prefs.moments || !room || room.length > 256) return
      const before = history()
      const after = noteDm(before, room, who, day)
      if (before === after) return
      streaks = after
      store.write(streakKey, streaksValue(after))
      activity()
    },
    streak(room: string, day: number) {
      if (!member() || !prefs.on || !prefs.moments || account.store.getState().streamer) return null
      return streakShown(history(), room, day, false)
    },
    dispose() {
      closed = true
      offPrefs?.()
      offStreaks?.()
      offDaily?.()
      daily = null
      streaks = null
    },
  }
}

export type FxAccount = ReturnType<typeof openFxAccount>
