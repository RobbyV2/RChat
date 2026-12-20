import { arrangeDms, dmListPrefs, compareDms, type DmLike, type DmServerSort } from '../dm_list'
import { type Layout } from '../nav_layout'
import { answer, core } from './core_load'
import { dmRoomId } from './dm'
import { displayName, requests, visibleContacts, type Contact } from './contacts'

// The P2P conversations a list shows: mutual contacts, newest conversation first, then by the
// name shown. `lastTs` gives the time of a contact's newest message (0 without one).
export const conversations = (contacts: Contact[], lastTs: (ik: string) => number) =>
  visibleContacts(contacts)
    .filter(c => c.state === 'mutual')
    .sort((a, b) => lastTs(b.ik) - lastTs(a.ik) || displayName(a).localeCompare(displayName(b)))

const conversationIds = (contacts: Contact[], me: string, pins: readonly string[]) => {
  const rows = contacts.map(({ ik, state, ignored }) => ({ ik, state, ignored }))
  return answer<{ pinned: number[]; rows: [number, string][] }>(
    core().peerConversations(me, JSON.stringify(rows), JSON.stringify(pins))
  )
}

// Only mutual, visible contacts of this identity may contribute a pinned conversation.
export const pinnedContacts = (contacts: Contact[], me: string | null, pins: readonly string[]) => {
  if (!me || !pins.length) return []
  return conversationIds(contacts, me, pins).pinned.map(index => contacts[index])
}

const comparePeers =
  (sort: DmServerSort) => (a: DmLike<string | number>, b: DmLike<string | number>) => {
    if (sort === 'name') return compareDms(sort)(a, b)
    const byTime = (a.last_message_id ?? 0) - (b.last_message_id ?? 0)
    return (
      (sort === 'recent' ? -byTime : byTime) ||
      a.other.display_name.localeCompare(b.other.display_name) ||
      a.other.username.localeCompare(b.other.username)
    )
  }

// The unpinned contacts of an identity, with this device's order and read state.
export function peerConversationRows(
  contacts: Contact[],
  me: string | null,
  rooms: Record<string, { lastTs: number; unread: number; pings: number }>,
  layout: Layout,
  open: string | null,
  marked = (_room: string, summary: { unread: number; pings: number }) =>
    !!(summary.unread || summary.pings)
) {
  if (!me) return []
  const rank = new Map(layout.peerOrder?.map((room, index) => [room, index]))
  const rows = conversationIds(contacts, me, layout.peerPinned ?? []).rows.map(([index, id]) => {
    const contact = contacts[index]
    const summary = rooms[id]
    return {
      id,
      contact,
      other: { username: contact.ik, display_name: displayName(contact) },
      friend: true,
      last_message_id: summary?.lastTs ?? 0,
      unread: !!summary && marked(id, summary),
    }
  })
  const prefs = dmListPrefs(layout)
  if (prefs.sort === 'custom')
    rows.sort(
      (a, b) =>
        (rank.get(a.id) ?? Infinity) - (rank.get(b.id) ?? Infinity) || comparePeers('recent')(a, b)
    )
  return arrangeDms(
    rows,
    prefs,
    row => row.unread,
    open ? dmRoomId(me, open) : null,
    null,
    comparePeers
  )
}

export function conversationPage<T>(rows: readonly T[], size: number, open: T | undefined) {
  const page = rows.slice(0, size)
  const tail = open !== undefined && !page.includes(open) ? [open] : []
  return { rows: [...page, ...tail], tail, more: rows.length > size }
}

// The P2P part of the instance's DM list: hidden until P2P runs for the account, then its
// conversations and the number of message requests (a row for them only when there are some).
export const p2pDmSection = (st: {
  account: string | null
  enabled: boolean
  contacts: Contact[]
  lastTs: (ik: string) => number
}) =>
  st.account === null || !st.enabled
    ? null
    : { rows: conversations(st.contacts, st.lastTs), requests: requests(st.contacts).length }

// Contacts can be added (and our code shown) only from the tab that runs P2P, once it started.
export const addsContacts = (st: { enabled: boolean; loading: boolean; elsewhere: boolean }) =>
  st.enabled && !st.loading && !st.elsewhere

// The P2P servers stored here are still being read: P2P is starting, or runs in this tab and
// hasn't listed them yet. Not while another tab runs it, nor once it failed.
export const serversLoading = (st: {
  enabled: boolean
  loading: boolean
  countsLoaded: object | null
  elsewhere: boolean
  error: string | null
}) => st.enabled && st.error === null && (st.loading || (st.countsLoaded === null && !st.elsewhere))
