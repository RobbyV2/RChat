import { begin } from './command_log/capture'
import { background } from './api_errors'
import type { AccountSession } from './client/session'
import { markSeen, type OnlyYou, onlyYouEmpty, takeNotices } from './only_you'
import type { RChatState } from './store_types'
import type { WsEvent } from './types'
import { ops } from './api/gen'

// The store's replies only this account sees: the newest page the instance keeps, the `notice`
// event, and dismissing them. Kept apart from store.ts.

type SetState = (partial: Partial<RChatState> | ((s: RChatState) => Partial<RChatState>)) => void

export interface OnlyYouDeps {
  acct: AccountSession
  set: SetState
  get: () => RChatState
}

export const onlyYouInitial = () => ({ onlyYou: onlyYouEmpty() })

export const onlyYouSlice = (d: OnlyYouDeps) => {
  const { acct, set, get } = d
  const api = acct.api
  const { live, sessionMark } = acct.lifetime
  const patch = (fn: (o: OnlyYou) => OnlyYou) => set(s => ({ onlyYou: fn(s.onlyYou) }))

  const load = async () => {
    const at = sessionMark()
    try {
      const page = await live(api.call(ops.list_notices, { query: {} }))
      if (at !== sessionMark()) return
      patch(o => takeNotices(o, page.notices))
    } catch (e) {
      background('loading notices failed')(e)
    }
  }

  const actions = {
    // Dismisses notices: they leave their channel and the inbox.
    dismissNotices: async (ids: number[]) => {
      const before = get().onlyYou
      const pending = ids.filter(id => before.items[id]?.seen === false)
      if (!pending.length) return
      const at = sessionMark()
      const marked = markSeen(before, pending)
      patch(() => marked)
      try {
        await live(api.call(ops.mark_notices_seen, { body: { ids: pending } }))
      } catch (e) {
        if (at !== sessionMark()) return
        // Restore only our optimistic change. A refresh can have confirmed a dismissal
        // on another device while this request was in flight.
        const items = { ...get().onlyYou.items }
        const restore = pending.filter(id => items[id] === marked.items[id])
        if (!restore.length) return
        for (const id of restore) items[id] = before.items[id]
        patch(o => ({ ...o, items }))
        get().showToast("Couldn't dismiss. Try again.")
        background('dismissing notices failed')(e)
      }
    },
  }

  const onEvent = (ev: WsEvent): boolean => {
    if (ev.type !== 'notice') return false
    if (get().me?.username !== ev.username) return true
    if (!get().onlyYou.items[ev.notice.id])
      begin(acct, () => ({ kind: 'notice', notice: ev.notice }))?.('info')
    patch(o => takeNotices(o, [ev.notice]))
    if (ev.notice.kind === 'reminder') get().showToast(`Reminder: ${ev.notice.text}`)
    if (ev.notice.kind === 'scheduled') get().showToast(ev.notice.text)
    return true
  }

  // After a resync: the newest page again.
  const reload = () => void load()

  const forget = () => {}

  return { actions, onEvent, load, reload, forget }
}
