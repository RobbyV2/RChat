import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import { feedAvailable } from '../feed_navigation'
import { cell, type Cell, type Live } from '../place/live'
import type { Section } from './timeline'

// The palette chooses a view, never an audience or a second account. Keep the
// request off the URL and drop it when leaving the feed or ending this login.
interface Request {
  section: Section
  id: number
  clear: () => void
}
const requests = new WeakMap<AbortSignal, Cell<Request | null>>()
let next = 0

function forSession(mark: AbortSignal) {
  let slot = requests.get(mark)
  if (!slot) {
    slot = cell<Request | null>(null)
    requests.set(mark, slot)
  }
  return slot
}

export function feedRequest(account: AccountSession): Live<Request | null> {
  return forSession(account.lifetime.sessionMark())
}

export function openFeed(account: AccountSession, section: Section) {
  const { store, lifetime } = account
  const state = store.getState()
  if (client.shown() !== account || !feedAvailable(state)) return
  if (state.guest && section !== 'local' && section !== 'media') return
  const mark = lifetime.sessionMark()
  if (!state.feedOpen) state.goHome('feed')
  if (mark.aborted || !store.getState().feedOpen || client.shown() !== account) return
  const slot = forSession(mark)
  slot.get()?.clear()
  const clear = () => {
    off()
    mark.removeEventListener('abort', clear)
    if (slot.get()?.clear === clear) slot.set(null)
  }
  const off = store.subscribe(s => {
    if (!s.feedOpen || !s.home || !feedAvailable(s)) clear()
  })
  mark.addEventListener('abort', clear, { once: true })
  slot.set({ section, id: ++next, clear })
}
