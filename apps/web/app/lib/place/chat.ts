import { hostedPoll, peerPollOps, sealedPollOps, type PollOps } from './polls'
import { removalKey } from '../p2p/embed_removal'
import type { AccountSession } from '../client/session'
import { groupPillKeys } from '../group_pings'
import { hex } from '../p2p/roles'
import { sharedReactionTarget } from '../p2p/dm'
import { mentionHandle } from '../display_name'
import { emojiBase, sameEmoji } from '../reactions'
import { groupPills, knownMentions, userRefFor } from '../selectors'
import type { Message, UserRef } from '../types'
import { defineFeature } from './feature'
import { hostedChannelLinks, peerChannelLinks, type FindChannels } from './channel_links'
import { derived, fromStore, type Live } from './live'
import { heldPeople, hostedPeople, roomGroups, type MentionPeople } from './mention_people'
import type { ListKind, P2pDm, P2pRoom } from './place'
import { reactPickOf, shownOf, type Shown } from './shown'

// Someone a message mentions, as its pill shows them.
export interface Mentioned {
  user: UserRef
  mine: boolean
  label: string
  // The server whose member card and look the pill opens (null: none of a server's own); a
  // place whose pills open nothing has no card.
  card: { server: string | null } | null
}

export interface MentionedRole {
  name: string
  color: string | null
  // Hosted roles use the server owner's name-filter setting.
  hostedOwner?: string | null
}

const sameRole = (a: MentionedRole | null, b: MentionedRole | null) =>
  a?.name === b?.name && a?.color === b?.color && a?.hostedOwner === b?.hostedOwner

// What the shared message components (reactions, toolbar, mentions, editor) ask of the place
// their messages are in.
export interface Chat {
  poll: (m: Message, event?: string) => PollOps
  toggleReaction: (m: Message, emoji: string, note?: boolean) => void
  loadReactors: (m: Message, emoji: string) => Promise<UserRef[]>
  openReactPicker: (m: Message, anchor: HTMLElement | null) => void
  // The removal bound to the card currently shown, including the stable event id in a peer list.
  removeEmbed: (m: Message, index: number, event?: string) => (() => void) | null
  setPreviewsHidden: (m: Message, hidden: boolean, event?: string) => void
  // Your own identity here, as authors carry it in `username`.
  self: Live<string | null>
  // The candidates that are people here, newline-joined.
  known: (m: Message, candidates: string[]) => Live<string>
  mention: (username: string) => Live<Mentioned>
  groupPills: (m: Message, event?: string) => Live<string>
  groupRole: (key: string) => Live<MentionedRole | null>
  // Who a mention typed in `list` of the place can name.
  people: (list: ListKind) => MentionPeople
  channels: Live<FindChannels>
  // The picture of a link preview a message carries, once it checks out here; null where
  // messages carry none.
  cardPicture: (thumb: string | undefined) => Promise<string | null>
  // Whether messages here load what they show (images, grammars) from the instance by
  // themselves.
  fetches: boolean
}

const sameMention = (a: Mentioned, b: Mentioned) => a.user === b.user && a.mine === b.mine
// A P2P list makes a member's user value on each read: the pill follows what it shows.
const sameLook = (a: Mentioned, b: Mentioned) =>
  a.mine === b.mine &&
  a.label === b.label &&
  a.user.username === b.user.username &&
  a.user.avatar_kind === b.user.avatar_kind &&
  a.user.avatar_color === b.user.avatar_color

const hosted = (
  account: AccountSession,
  where: { server: string } | { dmId: number } | null
): Chat => {
  const { store } = account
  const server = where !== null && 'server' in where ? where.server : null
  const card = { server }
  const people: Partial<Record<ListKind, MentionPeople>> = {}
  return {
    poll: m => (m.e2ee ? sealedPollOps(account, m) : hostedPoll(account, m)),
    toggleReaction: (m, emoji, note) => store.getState().toggleReaction(m, emoji, note),
    loadReactors: (m, emoji) => store.getState().loadReactors(m.id, emoji),
    openReactPicker: (m, anchor) => store.getState().openReactPicker(m, anchor),
    removeEmbed: (m, index) => () => store.getState().removeEmbed(m, index),
    setPreviewsHidden: (m, hidden) => void store.getState().setPreviewsHidden(m.id, hidden),
    self: fromStore(store, s => s.me?.username ?? null),
    known: (m, candidates) => fromStore(store, s => knownMentions(s, m, candidates)),
    mention: username =>
      fromStore(
        store,
        s => {
          const user = userRefFor(s, username)
          return { user, mine: s.me?.username === username, label: mentionHandle(user), card }
        },
        sameMention
      ),
    groupPills: m => fromStore(store, s => groupPills(s, m)),
    groupRole: key =>
      fromStore(
        store,
        s => {
          if (!key.startsWith('r')) return null
          const id = Number(key.slice(1))
          const places = server === null ? Object.values(s.servers) : [s.servers[server]]
          for (const place of places) {
            const role = place?.roles.find(r => r.id === id)
            if (role) return { name: role.name, color: role.color, hostedOwner: place.creator }
          }
          return null
        },
        sameRole
      ),
    channels: hostedChannelLinks(account, server),
    people: list => (people[list] ??= hostedPeople(account, where, list)),
    cardPicture: () => Promise.resolve(null),
    fetches: true,
  }
}

const peer = (place: P2pRoom | P2pDm) => {
  const { app, account } = place
  const shown = shownOf(place)
  const named = derived(shown, s => s.names)
  const target = (list: Shown, m: Message) => {
    const row = list.stored(m)
    const { chat, thread } = app.useP2p.getState()
    if (!chat || chat.room !== place.room || !row || !sharedReactionTarget(row)) return
    if (place.list === 'thread' && (!thread || thread.ch !== (chat.ch ?? null))) return
    return row
  }
  const people = heldPeople(() => shown.get().people, shown.subscribe)
  const channelPeople = place.kind === 'p2pRoom' ? { ...people, groups: roomGroups(place) } : people
  const chat: Chat = {
    poll: (m, event) => peerPollOps(place, m, event),
    toggleReaction: (m, emoji, note = true) => {
      const current = target(shown.get(), m)
      if (!current) return
      const adding = !current.reactions.some(r => sameEmoji(r.key, emoji) && r.me)
      if (adding && note) {
        const s = account.store.getState()
        s.noteEmoji(emojiBase(s.emoji, emoji), emoji)
      }
      void app.p2pDm.react(current.id, emoji, adding)
    },
    loadReactors: async (m, emoji) => {
      const list = shown.get()
      const current = target(list, m)
      return (current?.reactions.find(r => sameEmoji(r.key, emoji))?.by ?? []).map(list.user)
    },
    openReactPicker: (m, anchor) => {
      if (target(shown.get(), m)) reactPickOf(place).set({ m, anchor })
    },
    removeEmbed: (m, index, event) => {
      const row = event ? shown.get().message(event) : undefined
      if (!row || row.archived || row.emb !== m.rich_embeds) return null
      const key = removalKey(row, index)
      return key ? () => void app.p2pDm.removeEmbed(row.id, key) : null
    },
    setPreviewsHidden: (_m, hidden, event) => {
      const row = event ? shown.get().message(event) : undefined
      if (row && !row.archived) void app.p2pDm.setPreviewsHidden(row.id, hidden)
    },
    self: derived(shown, s => s.me),
    known: (_m, candidates) =>
      derived(named, names => candidates.filter(c => names.has(c)).join('\n')),
    // A P2P identity carries its key where an account carries its username: its name is its
    // handle.
    mention: name => {
      const read = (from: () => Shown) => {
        let held: Mentioned | null = null
        return () => {
          const list = from()
          const ik = list.names.get(name)
          const user = list.user(ik ?? '')
          const next = {
            user,
            mine: ik !== undefined && ik === list.me,
            label: user.display_name,
            card: null,
          }
          if (held === null || !sameLook(held, next)) held = next
          return held
        }
      }
      return {
        get: read(shown.get),
        subscribe: shown.subscribe,
        ...(shown.initial ? { initial: read(shown.initial) } : {}),
      }
    },
    groupPills: (m, event) =>
      fromStore(app.useP2p, state => {
        if (place.kind !== 'p2pRoom') return ''
        const list = shown.get()
        const id = event ?? list.idOf(m.id)
        return id === null
          ? ''
          : groupPillKeys(list.message(id)?.group_mentions, state.servers[place.room]?.roles)
      }),
    groupRole: key =>
      fromStore(
        app.useP2p,
        state => {
          if (place.kind !== 'p2pRoom' || !key.startsWith('r')) return null
          const r = state.servers[place.room]?.roles.find(r => r.id === key.slice(1))
          return r ? { name: r.name, color: hex(r.color) ?? null } : null
        },
        sameRole
      ),
    channels: peerChannelLinks(app, place.kind === 'p2pRoom' ? place.room : null),
    people: list => (list === 'main' ? channelPeople : people),
    cardPicture: thumb => app.p2pFiles.thumb(thumb),
    fetches: false,
  }
  return chat
}

export const chat = defineFeature<Chat>('chat', {
  hostedServer: place => hosted(place.account, { server: place.server }),
  p2pRoom: peer,
  hostedDm: place => hosted(place.account, { dmId: place.dmId }),
  p2pDm: peer,
})

const own = new WeakMap<AccountSession, Chat>()

// The account's own hosted chat, for what shows outside any place.
export const accountChat = (account: AccountSession): Chat => {
  let known = own.get(account)
  if (!known) {
    known = hosted(account, null)
    own.set(account, known)
  }
  return known
}
