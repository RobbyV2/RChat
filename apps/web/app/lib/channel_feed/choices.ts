import type { AccountSession } from '../client/session'
import { cell, constant, type Live } from '../place/live'
import { device } from '../platform'
import { arr, int, obj, str } from '../schema'
import { canReadSharedStorage, defineSetting, fieldCodec } from '../settings'
import { MAX_CHANNELS, type Source } from './history'
import { canReadChannels, eligibleChannel } from './sources'

const saveError = 'This device could not save your channel choices.'
const empty: readonly Source[] = Object.freeze([])
const none = constant(empty)
const source = obj({
  server: str({ min: 1, max: 512 }).refine(name => name.trim() === name, 'server key'),
  channel: int({ min: 1 }),
})
const same = (a: Source, b: Source) => a.server === b.server && a.channel === b.channel
const channels = arr(source, { max: MAX_CHANNELS }).refine(
  rows => rows.every((row, i) => rows.findIndex(other => same(row, other)) === i),
  'unique channels'
)

// A saved reference is a preference, never evidence of current membership.
// Resolve the channel again before showing a label or reading any messages.
const setting = defineSetting<Source[], [string, string]>({
  scope: 'account',
  key: (origin, username) => 'rchat_channel_feed:' + JSON.stringify([origin, username]),
  ...fieldCodec('channels', channels, []),
})

function owner(account: AccountSession) {
  return canReadChannels(account) ? (account.store.getState().me?.username ?? null) : null
}

function selection(account: AccountSession, user: string, mark: AbortSignal) {
  const { conn, store } = account
  const origin = conn.origin
  const current = () => !mark.aborted && conn.origin === origin && owner(account) === user
  const read = () => setting.read(conn, origin, user)
  const saved = cell(empty)
  const show = (rows: Source[]) => {
    const previous = saved.get()
    if (previous.length === rows.length && previous.every((row, i) => same(row, rows[i]))) return
    saved.set(Object.freeze(rows.map(row => Object.freeze(row))))
  }
  const refresh = () => {
    if (current()) show(read())
  }
  refresh()
  mark.addEventListener('abort', () => saved.set(empty), { once: true })
  const live: Live<readonly Source[]> = {
    get: () => (current() ? saved.get() : empty),
    initial: () => empty,
    subscribe(changed) {
      const off = saved.subscribe(changed)
      const stop = device().watch?.(setting.key(conn, origin, user), refresh)
      let active = current()
      const unsubscribe = store.subscribe(() => {
        const next = current()
        if (active === next) return
        active = next
        refresh()
        changed()
      })
      refresh()
      return () => {
        off()
        stop?.()
        unsubscribe()
      }
    },
  }
  return {
    user,
    origin,
    live,
    change(row: Source, enabled: boolean): string | null {
      if (!current()) return 'Sign in to choose channels.'
      if (!canReadSharedStorage()) return saveError
      const before = read()
      const has = before.some(item => same(item, row))
      if (enabled === has) {
        show(before)
        return null
      }
      if (enabled) {
        if (!eligibleChannel(account, row)) return 'This channel is unavailable.'
        if (before.length >= MAX_CHANNELS)
          return `Choose up to ${MAX_CHANNELS} channels. Remove one before adding another.`
      }
      const next = enabled ? [...before, row] : before.filter(item => !same(item, row))
      if (
        !(next.length ? setting.write(conn, next, origin, user) : setting.clear(conn, origin, user))
      )
        return saveError
      show(next)
      return null
    },
  }
}

const sessions = new WeakMap<AbortSignal, ReturnType<typeof selection>>()

function choices(account: AccountSession) {
  const user = owner(account)
  if (!user) return null
  const mark = account.lifetime.sessionMark()
  let found = sessions.get(mark)
  if (!found || found.user !== user || found.origin !== account.conn.origin) {
    found = selection(account, user, mark)
    sessions.set(mark, found)
  }
  return found
}

export function channelChoices(account: AccountSession): Live<readonly Source[]> {
  return choices(account)?.live ?? none
}

export function setChannelChoice(
  account: AccountSession,
  value: Source,
  enabled: boolean
): string | null {
  const checked = source.parse(value)
  if (!checked.ok) return 'This channel is unavailable.'
  const current = choices(account)
  return current ? current.change(checked.value, enabled) : 'Sign in to choose channels.'
}
