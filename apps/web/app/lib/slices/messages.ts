import { dmWriteBlock, messageLimit, policyOf, uploadLimit } from '../policy'
import { textPost } from '../place/text_post'
import { onDeadline } from '../deadline_list'
import { VIEWED_HISTORY_ENABLED } from '../offline/availability'
import { loadViewed } from '../offline/viewed'
import { allowsAlert } from '../notify'
import { hostedTimerKey, messageExpiry, timerFor } from '../disappearing'
import { FORWARD_FILES_UNSUPPORTED, FORWARD_NO_TEXT } from '../forward'
import { client } from '../client/client'
import { altError, altText, altToSend, describable } from '../alt_text'
import { cleanFile, keepsPhotoDetails, type Cleaned } from '../photo_details'
import type { AccountSession } from '../client/session'
// Messages and DMs: the loaded windows with their tails and heads, live appends, quotes and
// edits, pins, link cards, the outbox, embeds, P2P availability and the DM list.

import { draftSwitches, hostedSwitches, hostedViewSwitches, offHere } from '../place/features'
import { destinationChannel, loadedMessage, textOnlyDestination } from '../channel_content'

import { type PageOpts, type SearchParams, type SendOpts } from '../api'
import {
  type PendingUpload,
  type UploadMode,
  type UploadWatch,
  attachModes,
  p2pIdTaken,
  startMode,
  uploadPlace,
  uploadPercent,
} from '../attachments'
import { accountPrompt } from '../features'
import {
  clipAllowed,
  locatedQuote,
  quoteSource,
  sourceAccess,
  sourceForwards,
  sourceServer,
} from '../forward_viewing'
import { locateOnce, locatedNow } from '../forward_locate'
import { messageLinkUrl, parsePlaceLink, placeShareUrl } from '../message_links'
import { peerPlaceLabel } from '../place_link_pill'
import {
  type ComposerClip,
  type ForwardClip,
  type LinkClip,
  activeForward,
  clipPath,
  canForward,
  clipOf,
  forwardPending,
} from '../forward'
import { dropGroupMessage } from '../group_pings'
import { limitsOf, tooLargeText } from '../instance_limits'
import {
  DEFAULT_DM_QUERY,
  NO_DM_EDGE,
  compareDms,
  dmListPrefs,
  dmQuery,
  noteDmMessage,
  queryKey,
  type DmEdge,
  type DmQuery,
} from '../dm_list'
import {
  type OlderState,
  type Page,
  appendUnique,
  bumpFront,
  createPager,
  keyed,
  windowEdges,
} from '../lists'
import { mentionsUser } from '../mentions'
import { type Layout, noteSelfPin, unpinDm as unpinIn } from '../nav_layout'
import type { AlertInput } from '../notices'
import { followsThread, messageAlert, scopeOfKey } from '../notify'
import { newP2pId } from '../p2p'
import { unlinkPin, withPinnedAt, withoutPin } from '../pins'
import { mergePoll } from '../polls'
import {
  canAddEmoji,
  emojiBase,
  reacted,
  reactionCount,
  reactorKey,
  withReaction,
} from '../reactions'
import { hostedDelivered, hostedReacted } from '../fx/hosted_feed'
import { ownRead } from '../reads'
import {
  type Replying,
  editedQuote,
  fetchedQuote,
  fillQuote,
  quoteDeleted,
  quoteEdited,
  quoteOf,
  repliesToMe,
  replyMentionSetting,
  replyStartsMentioning,
  sendReply,
} from '../replies'
import { replyPreference } from '../reply_preference'
import { charCount } from '../rules'
import { nameWithUsername } from '../display_name'
import { shownActor } from '../server_profile'
import {
  SEARCH_PAGE,
  addSearchPage,
  sameSearch,
  searchParams,
  searchRetryAfter,
  searchTries,
  type SearchArgs,
} from '../search'
import { clockSample } from '../send_clock'
import { type Sed, applySed, lastEditable } from '../sed'
import { channelCan, scopeRule, userRefFor } from '../selectors'
import { sealedEditable, sealedTextOf, sealedTimerOf, sealedViewOf } from './e2ee'
import { imageFacts, sealFile } from '../e2ee/file_seal'
import { hashBlob } from '../sha256'
import {
  beginChannelPost,
  hostedPostRefusal,
  readSlowMessages,
  slowChannelId,
} from '../hosted_slowmode'
import { EMPTY_LEFT, cardsOf, withoutCard } from '../rich_embeds'
import type { Focus, Outgoing, OutgoingStatus, RChatState } from '../store_types'
import { isSystem, systemText } from '../system_messages'
import { offsetOf, pushOffset } from '../trust/token'
import type {
  BlockedUser,
  DmSummary,
  EditStub,
  Embed,
  Me,
  Message,
  MessageLocation,
  ReplyRef,
  RichEmbed,
  SearchResult,
  UserRef,
  WsEvent,
} from '../types'
import {
  staffAsked,
  staffEnded,
  staffOpened,
  staffReasonHeader,
  staffViewChannel,
} from '../staff_view'
import { type Nav, type View, threadKey, viewKey } from '../view'
import {
  WINDOW_MAX,
  createLru,
  findById,
  indexOfId,
  mergeSorted,
  patchById,
  trimWindow,
} from '../window'
import {
  Ended,
  emptySearch,
  type GetState,
  type Handlers,
  LIST_MAX,
  PAGE,
  type SetState,
  settled,
  shownView,
} from './ctx'
import { inForeground } from '../platform/notifications'
import { sleep, type Cancel } from '../clock'
import { refusalOf, statusOf } from '../api_errors'
import { ops } from '../api/gen'

export interface MessagesDeps {
  acct: AccountSession
  act: (fn: () => Promise<void>, checked?: boolean) => Promise<void>
  alertUser: (alert: AlertInput) => void
  banCheck: (e: unknown, server: string | null | undefined) => unknown
  clearAnchor: (key: string) => void
  clearView: (nav?: Nav) => void
  confirmDeleteMessage: (id: number, now?: boolean) => void
  epochs: Record<string, number>
  fail: (e: unknown) => void
  groupAlert: (m: Message, server: string) => boolean
  lateAnchor: Set<string>
  noteBlocked: (b: BlockedUser) => void
  noteTyper: (scope: string, username: string, name: string, on: boolean) => void
  noteUnblocked: (name: string) => void
  navigationIntent: () => () => boolean
  openChannelAt: (
    server: string,
    channelId: number,
    threadRootId: number | null,
    id: number,
    nav?: Nav,
    switching?: boolean
  ) => Promise<void>
  openDmAt: (
    dmId: number,
    threadRootId: number | null,
    id: number,
    nav?: Nav,
    switching?: boolean
  ) => Promise<void>
  persistGuestServers: (list: string[]) => void
  pinSelf: () => void
  readsHub: { more: () => boolean; refreshUnreads: () => void }
  saveForward: (
    clip: ComposerClip | null,
    source?: RChatState['forwardShowSource'],
    keepReceipt?: boolean
  ) => void
  saveLayout: (next: Layout) => void
  selfDmId: () => number | undefined
  toast: (text: string, name?: string) => void
}

const byId = (a: Message, b: Message) => a.id - b.id
export const dmKey = (d: DmSummary) => d.id
export const isSelfDm = (d: DmSummary) => d.is_self

const merge = mergeSorted<Message>

// Ids of optimistic messages, far above any real id.
export const OPT_BASE = 1e15
const mapLists = (
  messages: Record<string, Message[]>,
  fn: (list: Message[], key: string) => Message[]
) => {
  let out: Record<string, Message[]> | null = null
  for (const [key, list] of Object.entries(messages)) {
    const next = fn(list, key)
    if (next === list) continue
    out ??= { ...messages }
    out[key] = next
  }
  return out ?? messages
}

// The lists with message `id` patched by `fn`.
export const patchMessages = (
  s: RChatState,
  id: number,
  fn: (m: Message) => Message
): Partial<RChatState> => {
  const messages = mapLists(s.messages, list => patchById(list, id, fn))
  return messages === s.messages ? {} : { messages }
}

// A newer copy of a message replaces the shown one and keeps its reactions and poll votes.
export const updatedRow =
  (next: Message) =>
  (x: Message): Message => ({
    ...next,
    reactions: x.reactions,
    poll: next.poll && x.poll ? mergePoll(x.poll, next.poll) : next.poll,
  })

// A list without message `id`; with `rootOf`, its thread root counts one reply less.
const dropRow = (id: number, rootOf: number | null) => (list: Message[]) => {
  const i = indexOfId(list, id)
  const cut = unlinkPin(
    quoteDeleted(i === -1 ? list : [...list.slice(0, i), ...list.slice(i + 1)], id),
    id
  )
  return rootOf === null
    ? cut
    : patchById(cut, rootOf, m => ({
        ...m,
        reply_count: Math.max(0, m.reply_count - 1),
      }))
}

// The lists, open thread, replies and edit without message `id`.
export const dropDeletedIn = (
  s: RChatState,
  id: number,
  rootOf: number | null
): Partial<RChatState> => {
  const drop = dropRow(id, rootOf)
  const kept = { ...s.messages }
  delete kept[threadKey(id)]
  const messages = mapLists(kept, drop)
  const panel =
    s.panel?.kind === 'thread' && s.panel.root.id === id
      ? null
      : s.panel?.kind === 'thread' && s.panel.root.id === rootOf
        ? {
            ...s.panel,
            root: {
              ...s.panel.root,
              reply_count: Math.max(0, s.panel.root.reply_count - 1),
            },
          }
        : s.panel
  const replying = Object.fromEntries(
    Object.entries(s.replying).filter(([key, r]) => r.message.id !== id && key !== threadKey(id))
  )
  const belongs = (m: Message) => m.id === id || m.thread_root_id === id
  const results = s.search.results.filter(r => !belongs(r.message))
  // Pins are in pin order. A binary search by message id can leave the original behind.
  const pins = s.pins?.list
  const keptPins =
    pins &&
    unlinkPin(
      quoteDeleted(
        pins.filter(m => !belongs(m)),
        id
      ),
      id
    )
  return {
    messages,
    ...(results.length !== s.search.results.length ? { search: { ...s.search, results } } : {}),
    ...(s.pins && keptPins ? { pins: { ...s.pins, list: keptPins } } : {}),
    ...(s.reactPicker && belongs(s.reactPicker.message) ? { reactPicker: null } : {}),
    ...(s.activeDialog?.kind === 'poll_voters' && belongs(s.activeDialog.message)
      ? { activeDialog: null }
      : {}),
    panel:
      panel?.kind === 'thread' && panel.root.reply_to?.id === id
        ? { ...panel, root: quoteDeleted([panel.root], id)[0] }
        : panel,
    ...(Object.keys(replying).length === Object.keys(s.replying).length ? {} : { replying }),
    ...(s.editing && (s.editing.id === id || s.editing.key === threadKey(id))
      ? { editing: null }
      : {}),
  }
}

export const messagesSlice = (set: SetState, get: GetState, deps: MessagesDeps) => {
  const { acct } = deps
  const { canView, instanceTarget, requestViewing } = acct.viewing
  const { files: p2p, relays: relayBook } = acct
  const home = acct.conn
  const api = acct.api
  const { inSession, live, sessionMark } = acct.lifetime
  let optSeq = 0
  const nextTempId = () => OPT_BASE + ++optSeq
  const mentionsBy = (m: Message, username: string) =>
    replyStartsMentioning(m, replyMentionSetting.read(home, username))
  // Per session: a send or reaction that answers after the session ended lands nowhere, and one
  // still queued is never sent.
  let draining = new Set<string>()
  let reactionQueue = new Map<string, Promise<void>>()

  const pendingEmbeds = new Map<number, Embed[]>()
  const reactorCache = new Map<string, Promise<UserRef[]>>()
  const REACTOR_CACHE = 200
  const PENDING_EMBEDS_MAX = 256
  const VIEW_CACHE = 8
  const DETACH_AT = WINDOW_MAX * 2
  const rememberEmbeds = (id: number, embeds: Embed[]) => {
    pendingEmbeds.delete(id)
    pendingEmbeds.set(id, embeds)
    if (pendingEmbeds.size > PENDING_EMBEDS_MAX)
      pendingEmbeds.delete(pendingEmbeds.keys().next().value as number)
  }
  const applyEmbeds = (list: Message[]) =>
    pendingEmbeds.size === 0
      ? list
      : list.map(m => {
          const e = pendingEmbeds.get(m.id)
          return e && !m.embeds_hidden && e !== m.embeds ? { ...m, embeds: e } : m
        })
  const historyRows = (list: Message[]) => applyEmbeds(home.ws.groupEvents.history(list))

  const {
    act,
    alertUser,
    banCheck,
    clearAnchor,
    clearView,
    confirmDeleteMessage,
    epochs,
    fail,
    groupAlert,
    lateAnchor,
    noteBlocked,
    noteTyper,
    noteUnblocked,
    navigationIntent,
    openChannelAt,
    openDmAt,
    persistGuestServers,
    pinSelf,
    readsHub,
    saveForward,
    saveLayout,
    selfDmId,
    toast,
  } = deps

  // The query the pager's cursor belongs to; `/me` gives the first page of the default one.
  let dmAsked: DmQuery = DEFAULT_DM_QUERY
  // Within a query the edge only moves on, so paging again from the start hides nothing.
  const edgeTo = (edge: DmEdge, last: DmSummary | undefined): DmEdge => {
    if (queryKey(edge.query) !== queryKey(dmAsked)) return { query: dmAsked, last: last ?? null }
    if (!last || (edge.last && compareDms(dmAsked.sort)(last, edge.last) <= 0)) return edge
    return { ...edge, last }
  }
  const dmsPager = createPager<DmSummary>({
    read: () => get().dms,
    write: (dms, dmsMore, items) => {
      set(s => ({ dms, dmsMore, dmsEdge: edgeTo(s.dmsEdge, items.at(-1)) }))
      pinSelf()
    },
    fetchPage: (cursor, limit) => api.listDms(cursor, limit, dmAsked, sessionMark()),
    keyOf: dmKey,
    page: PAGE,
  })
  const dmPager = {
    ...dmsPager,
    reset: (cursor: string | null, keep?: boolean) => {
      dmAsked = DEFAULT_DM_QUERY
      return dmsPager.reset(cursor, keep)
    },
    // `/me`'s first page, in the default order. The same account keeps paging another order
    // where it was.
    head: (
      fresh: Pick<Me, 'dms' | 'dms_cursor' | 'dms_more'>,
      same: boolean,
      steady: boolean
    ): { resume: boolean; state: Partial<Pick<RChatState, 'dmsMore' | 'dmsEdge'>> } => {
      if (same && queryKey(dmAsked) !== queryKey(DEFAULT_DM_QUERY))
        return {
          resume: dmsPager.reset(null, true),
          state: fresh.dms_more ? {} : { dmsMore: false },
        }
      const was = same ? get().dmsEdge : NO_DM_EDGE
      dmAsked = DEFAULT_DM_QUERY
      return {
        resume: dmsPager.reset(fresh.dms_cursor, steady),
        state: { dmsMore: fresh.dms_more, dmsEdge: edgeTo(was, fresh.dms.at(-1)) },
      }
    },
    asking: () => queryKey(dmAsked),
  }
  // Pages again from the start when the sort or the friends filter changed.
  const askDms = () => {
    const want = dmQuery(dmListPrefs(get().layout))
    if (queryKey(want) === queryKey(dmAsked)) return
    dmsPager.reset(null)
    dmAsked = want
    set({ dmsMore: true, dmsEdge: { query: want, last: null } })
  }

  let dmGen = 0
  // The requests of the last search run; the next run aborts them.
  let searching: AbortController | null = null
  // The filters of the last search run, the only ones its cursor reads on for.
  let searchFor: SearchArgs | null = null
  const stopSearch = () => {
    searching?.abort()
    searching = null
    searchFor = null
    epochs.search = (epochs.search ?? 0) + 1
  }

  // A page asked for under the previous choices cannot restore a result or its cursor.
  const updateSearchAccess = (s: RChatState, prev: RChatState) => {
    const pending = s.search
    if (!pending.loading && !pending.results.length && !pending.hasMore) return
    if (s.settings === prev.settings && s.servers === prev.servers) return
    const off = (state: RChatState, room: string | null, ch: number | null = null) =>
      hostedSwitches(state, room, ch).part('message_search') === null
    const closed = (room: string, id: number | null) =>
      off(s, room, id) ||
      (id !== null && !!s.servers[room] && !s.servers[room].channels.some(c => c.id === id))
    const hereClosed = !hostedViewSwitches(s).part('message_search')
    const narrowed =
      hereClosed ||
      Object.entries(s.servers).some(([room, after]) => {
        const before = prev.servers[room]
        if (before === after) return false
        if (!off(prev, room) && off(s, room)) return true
        if (before?.channels === after.channels) return false
        const remaining = new Set(after.channels.map(c => c.id))
        return (
          before?.channels.some(c => !remaining.has(c.id)) ||
          after.channels.some(c => !off(prev, room, c.id) && off(s, room, c.id))
        )
      })
    if (!narrowed) return
    stopSearch()
    const results = hereClosed
      ? []
      : pending.results.filter(r => !closed(r.server, r.message.channel_id))
    set({ search: { ...emptySearch(), results } })
  }
  // DMs this account closed that a lookup by id returned, so their settings are kept.
  const closedDms = new Map<number, DmSummary>()

  const historyGen = new Map<string, number>()
  let historySeq = 0
  const newHistory = (key: string) => historyGen.set(key, ++historySeq)

  const askP2p = (msgs: Message[]) => {
    const known = get().p2pAvailability
    const hosters = [
      ...new Set(
        msgs.flatMap(m =>
          m.media?.kind === 'p2p' &&
          m.media.hoster !== null &&
          !Object.hasOwn(known, m.media.hoster)
            ? [m.media.hoster]
            : []
        )
      ),
    ]
    if (hosters.length) home.ws.sendVoice({ type: 'p2p_who', hosters })
  }

  const forgetPending = (keep: (key: string, upload: PendingUpload) => boolean) =>
    set(s => {
      const entries = Object.entries(s.pending)
      const kept = entries.filter(([key, upload]) => keep(key, upload))
      return kept.length === entries.length ? {} : { pending: Object.fromEntries(kept) }
    })

  // An edit in a channel that is gone for good can never be saved; an evicted view keeps it.
  const dropEditIn = (scopes: Set<string>) => {
    const ed = get().editing
    const channel = ed && findMessage(ed.id)?.channel_id
    if (ed && (scopes.has(ed.key) || (channel && scopes.has(`c${channel}`)))) set({ editing: null })
  }

  const messageKey = (channel_id: number | null, dm_id: number | null) => {
    if (channel_id !== null) return `c${channel_id}`
    if (dm_id !== null) return `d${dm_id}`
    return null
  }

  const TAIL_MAX = 200
  const tails = new Map<string, Message[]>()
  const holdTail = (key: string, m: Message) =>
    tails.set(key, merge(tails.get(key) ?? [], [m]).slice(-TAIL_MAX))
  const takeTail = (key: string, after: number) => {
    const held = tails.get(key) ?? []
    tails.delete(key)
    return held.filter(m => m.id > after)
  }
  // Per session: a first page that answers after its session ended (`fetchPage` throws `Ended`)
  // lands nowhere and holds no live message of the next session back.
  let heads = new Map<string, number>()
  const loadingHead = (key: string) => (heads.get(key) ?? 0) > 0
  const holding = (key: string) => detached(key) || loadingHead(key)
  const headLoad = async <T>(key: string, run: () => Promise<T>): Promise<T> => {
    const mine = heads
    mine.set(key, (mine.get(key) ?? 0) + 1)
    const cached = get().messages[key]
    if (!cached || cached.length) set(s => ({ stale: { ...s.stale, [key]: true } }))
    try {
      const page = await run()
      if (mine !== heads) throw new Ended()
      return page
    } catch (e) {
      if (mine !== heads) throw e
      if (heads.get(key) === 1) {
        const caught = detached(key) ? [] : takeTail(key, 0)
        set(s => ({
          messages:
            caught.length && s.messages[key]
              ? { ...s.messages, [key]: applyEmbeds(merge(s.messages[key], caught)) }
              : s.messages,
          stale: keyed(s.stale, key, null),
        }))
      }
      throw e
    } finally {
      const left = (mine.get(key) ?? 1) - 1
      if (left > 0) mine.set(key, left)
      else mine.delete(key)
    }
  }
  const mapTails = (fn: (list: Message[]) => Message[]) => {
    for (const [key, list] of tails) {
      const next = fn(list)
      if (next !== list) tails.set(key, next)
    }
  }

  const patchMessage = (id: number, fn: (m: Message) => Message) => {
    const patch = (list: Message[]) => patchById(list, id, fn)
    mapTails(patch)
    set(s => patchMessages(s, id, fn))
  }

  const findMessage = (id: number) => loadedMessage(get(), id)

  const patchReactions = (id: number, fn: (m: Message) => Message) => {
    patchMessage(id, fn)
    set(s =>
      s.panel?.kind === 'thread' && s.panel.root.id === id
        ? { panel: { ...s.panel, root: fn(s.panel.root) } }
        : {}
    )
  }

  const forgetReactors = (key: string) => void reactorCache.delete(key)

  // The pins window reads through the gated list, so it only shows what the viewer may read.
  let pinsGen = 0
  const labelsOffline = () => get().wsStatus !== 'green' && get().channelLabelEpoch > 0
  const loadPins = (key: string) => {
    pinsGen += 1
    const gen = pinsGen
    const id = Number(key.slice(1))
    const view = get().view
    const current = () => gen === pinsGen && get().pins?.key === key
    const read = async () => {
      if (key[0] === 'd') return api.call(ops.dm_pins, { path: { id } })
      if (view?.kind === 'channel') {
        if (labelsOffline()) await get().discoverChannels(view.server, true)
        const target = instanceTarget(get(), view.server, id)
        if (!current() || (target ? !canView(target) : get().channelLabelEpoch > 0))
          throw new Ended()
      }
      return api.call(ops.channel_pins, { path: { id } })
    }
    void read().then(
      list => {
        if (!current()) return
        const fresh = home.ws.groupEvents.history(list.filter(remember))
        set({ pins: { key, list: fresh, failed: false } })
        home.ws.groupEvents.loadedPage(fresh)
        askP2p(fresh)
      },
      (e: unknown) => {
        if (!current()) return
        const staff = staffViewChannel(e)
        if (staff !== null) set(s => staffAsked(s, staff))
        set(s => (s.pins ? { pins: { ...s.pins, failed: true } } : {}))
      }
    )
  }

  const setPinned = (id: number, at: number | null) => {
    patchReactions(id, m => withPinnedAt(m, at))
    if (at === null)
      set(s =>
        s.pins?.list && s.pins.list.some(m => m.id === id)
          ? { pins: { ...s.pins, list: withoutPin(s.pins.list, id) } }
          : {}
      )
  }

  const refreshPins = (id: number) => {
    const pins = get().pins
    if (pins?.list?.some(m => m.id === id)) loadPins(pins.key)
  }

  const quotes = new Map<number, ReplyRef>()
  const quoteReads = new Set<number>()
  let quoteGen = 0

  const held = (id: number) =>
    findMessage(id) ?? [...tails.values()].map(list => findById(list, id)).find(Boolean)

  // A message or its attachment went away: stop serving our file and drop downloaded copies,
  // whether or not the message is loaded here.
  const unhost = (id: number) => {
    const media = held(id)?.media
    const attachment = media?.id ?? deadlines.get(id)?.attachment
    if (attachment) {
      acct.media.forget(attachment)
      acct.textPreviews.forget(attachment)
    }
    if (media?.kind === 'p2p' && media.hoster === get().me?.username) p2p.removeFile(media.id)
    p2p.forgetMessage(id)
  }

  const readQuote = (m: Message) => {
    const ref = m.reply_to
    if (!ref?.partial || quoteReads.has(m.id) || !held(m.id)) return
    quoteReads.add(m.id)
    const gen = quoteGen
    const page = { around: m.id, limit: 1 }
    const read =
      m.thread_root_id !== null
        ? api.threadMessages(m.thread_root_id, page)
        : m.channel_id !== null
          ? api.channelMessages(m.channel_id, page)
          : m.dm_id !== null
            ? api.dmMessages(m.dm_id, page)
            : null
    if (!read) return
    read
      .then(list => {
        if (gen !== quoteGen || !held(m.id)) return
        const quote = fetchedQuote(list, m.id, ref)
        quotes.set(m.id, quote)
        patchReactions(m.id, x => (x.reply_to?.partial ? { ...x, reply_to: quote } : x))
      })
      .catch(() => {})
      .finally(() => {
        if (gen === quoteGen) quoteReads.delete(m.id)
      })
  }

  const withQuote = (m: Message): Message => {
    if (!m.reply_to?.partial) return m
    const own = findMessage(m.id)?.reply_to
    const known = own && !own.partial ? own : quotes.get(m.id)
    return fillQuote(m, known, findMessage(m.reply_to.id)) ?? m
  }

  // Does anything shown quote message `id` (a reply's quote we may refresh)?
  const quoted = (id: number) => {
    const quotes_ = (list: Message[]) =>
      list.some(m => m.reply_to?.id === id && !m.reply_to.deleted)
    const { messages, panel } = get()
    return (
      Object.values(messages).some(quotes_) ||
      [...tails.values()].some(quotes_) ||
      [...quotes.values()].some(q => q.id === id && !q.deleted) ||
      (panel?.kind === 'thread' && panel.root.reply_to?.id === id)
    )
  }

  // An edit in a server channel arrives as a stub without content: whoever shows the message
  // (or a quote of it) re-reads it through the list, which applies the read-history rules.
  const rereads = new Map<number, boolean>()
  const rereadEdited = (ev: EditStub & { channel_id: number | null }) => {
    const { id, channel_id } = ev
    const root = ev.thread_root_id ?? null
    if (!held(id) && !quoted(id)) return
    const page = { around: id, limit: 1 }
    const load =
      root !== null
        ? () => api.threadMessages(root, page)
        : channel_id !== null
          ? () => api.channelMessages(channel_id, page)
          : null
    if (!load) return
    if (rereads.has(id)) {
      rereads.set(id, true)
      return
    }
    rereads.set(id, false)
    const gen = quoteGen
    const read = load()
    read
      .then(list => {
        if (gen !== quoteGen) return
        const m = list.find(x => x.id === id)
        if (m) applyUpdated(m)
      })
      .catch(() => {})
      .finally(() => {
        if (gen !== quoteGen) return
        const again = rereads.get(id)
        rereads.delete(id)
        if (again) rereadEdited(ev)
      })
  }

  // A newer copy of a message (an edit, a call log update): replaces the shown one but keeps
  // its reactions, and quotes of it take the new text.
  const applyUpdated = (m: Message) => {
    if (!remember(m)) return sweepExpired()
    const next = withQuote(m)
    if (next.embeds_hidden) pendingEmbeds.delete(next.id)
    patchReactions(next.id, updatedRow(next))
    readQuote(next)
    for (const [id, q] of quotes) {
      const e = editedQuote(q, next)
      if (e !== q) quotes.set(id, e)
    }
    mapTails(list => quoteEdited(list, next))
    set(s => {
      const messages = mapLists(s.messages, list => quoteEdited(list, next))
      const root = s.panel?.kind === 'thread' ? s.panel.root : null
      const rootQuote = root?.reply_to ? editedQuote(root.reply_to, next) : (root?.reply_to ?? null)
      const replying = Object.entries(s.replying).some(([, r]) => r.message.id === next.id)
        ? Object.fromEntries(
            Object.entries(s.replying).map(([k, r]) => [
              k,
              r.message.id === next.id
                ? { ...r, message: { ...next, reactions: r.message.reactions } }
                : r,
            ])
          )
        : s.replying
      return {
        ...(messages === s.messages ? {} : { messages }),
        ...(root && rootQuote !== root.reply_to
          ? { panel: { kind: 'thread' as const, root: { ...root, reply_to: rootQuote } } }
          : {}),
        ...(replying === s.replying ? {} : { replying }),
      }
    })
  }

  // The message Up and `s/` edit from the composer of `key`: your newest one there.
  const editTarget = (key: string) => {
    const { messages, panel, me } = get()
    const root =
      panel?.kind === 'thread' && threadKey(panel.root.id) === key
        ? (findMessage(panel.root.id) ?? panel.root)
        : null
    return lastEditable(messages[key] ?? [], me?.username, root)
  }

  // A message still showing its attachment (not removed or expired) may have no text.
  const attached = (m: Message) => !!m.media && !m.media.removed

  // Resolves with the sent message once the outgoing `tempId` is delivered, or `null` when it
  // fails or is cancelled.
  const waitingForms = new Set<number>()
  const sentWaiters = new Map<number, ((m: Message | null, error?: unknown) => void)[]>()
  const settleSent = (tempId: number, m: Message | null, error?: unknown) => {
    waitingForms.delete(tempId)
    const waiting = sentWaiters.get(tempId)
    sentWaiters.delete(tempId)
    for (const w of waiting ?? []) w(m, error)
  }
  const sentAs = (tempId: number, withError = false) =>
    new Promise<Message | null>((resolve, reject) => {
      if (withError) waitingForms.add(tempId)
      const settled = (message: Message | null, error?: unknown) =>
        withError && error !== undefined ? reject(error) : resolve(message)
      sentWaiters.set(tempId, [...(sentWaiters.get(tempId) ?? []), settled])
    })

  const editOff = (key: string | null) => offHere(draftSwitches(get(), key), 'edits')

  const sedOn = async (m: Message, sed: Sed) => {
    const off = editOff(messageKey(m.channel_id, m.dm_id))
    if (off) {
      fail(new Error(off))
      return false
    }
    const next = applySed(m.content, sed)
    if (next === null) {
      fail(new Error('No match in your last message'))
      return false
    }
    if (next === m.content) return true
    if (!next.trim() && !attached(m)) {
      confirmDeleteMessage(m.id)
      return true
    }
    try {
      await get().editText(m, next)
      return true
    } catch (e) {
      fail(e)
      return false
    }
  }

  const liveKey = (key: string) => {
    const { view, panel } = get()
    return (
      (view !== null && viewKey(view) === key) ||
      (panel?.kind === 'thread' && threadKey(panel.root.id) === key)
    )
  }

  const views = createLru<string>(VIEW_CACHE, liveKey)

  const forgetViews = (keys: string[]) => {
    if (!keys.length) return
    for (const key of keys) {
      tails.delete(key)
      heads.delete(key)
      historyGen.delete(key)
      lateAnchor.delete(key)
      views.delete(key)
    }
    const without = <T>(map: Record<string, T>) => {
      if (!keys.some(k => k in map)) return map
      const next = { ...map }
      for (const k of keys) delete next[k]
      return next
    }
    set(s => ({
      messages: without(s.messages),
      older: without(s.older),
      newer: without(s.newer),
      stale: without(s.stale),
      focus: without(s.focus),
      unreadAnchor: without(s.unreadAnchor),
      atBottom: without(s.atBottom),
    }))
  }

  const touchView = (key: string) => forgetViews(views.touch(key))

  const appendLive = (key: string, msgs: Message[], create = false): Partial<RChatState> | null => {
    const s = get()
    const cur = s.messages[key]
    if (!cur && !(create && liveKey(key))) return {}
    const merged = merge(cur ?? [], applyEmbeds(msgs))
    const bottom = liveKey(key) && s.atBottom[key] === true
    if (!bottom && merged.length > DETACH_AT) return null
    const bounded =
      bottom && !s.older[key]?.loading
        ? trimWindow(merged, 'newest')
        : { list: merged, trimmed: false }
    if (bounded.trimmed) newHistory(key)
    const anchor = s.unreadAnchor[key]
    const cut = bounded.trimmed && anchor > 0 && anchor < (bounded.list[0]?.id ?? 0)
    return {
      messages: { ...s.messages, [key]: bounded.list },
      ...(bounded.trimmed ? { older: { ...s.older, [key]: { more: true, loading: false } } } : {}),
      ...(cut ? { unreadAnchor: { ...s.unreadAnchor, [key]: 0 } } : {}),
    }
  }

  const holdLive = (key: string, msgs: Message[]): Partial<RChatState> => {
    for (const m of msgs) holdTail(key, m)
    return { newer: { ...get().newer, [key]: { more: true, loading: false } } }
  }

  const withoutEmbed = (embeds: Embed[], ord: number, banner: boolean) =>
    banner
      ? embeds.map(e =>
          e.ord === ord
            ? { ...e, banner_removed: true, image_url: null, placeholder: null, video: null }
            : e
        )
      : embeds.filter(e => e.ord !== ord)

  // A message is gone (deleted alone or in a bulk delete): drops it from every list, the open
  // thread, replies and edits.
  // `counted` is false when the caller already removed it and the event still follows.
  const dropDeleted = (
    id: number,
    threadRootId: number | null,
    server: string | null,
    counted = true
  ) => {
    dropLinkCards(id)
    set(s => {
      const groupPings = dropGroupMessage(s.groupPings, id)
      return groupPings === s.groupPings ? {} : { groupPings }
    })
    if (server !== null) {
      acct.inviteUpdates.staleInvites(server)
      acct.inbox.follows.removed(server, threadRootId, id)
    }
    const rootOf = counted && recent.get(id) !== null ? threadRootId : null
    if (deadlines.has(id) || recent.has(id)) noteRecent(id, null)
    unhost(id)
    deadlines.delete(id)
    pendingEmbeds.delete(id)
    for (const k of reactorCache.keys()) if (k.startsWith(id + ':')) reactorCache.delete(k)
    for (const [owner, quote] of quotes) if (owner === id || quote.id === id) quotes.delete(owner)
    const drop = dropRow(id, rootOf)
    tails.delete(threadKey(id))
    views.delete(threadKey(id))
    mapTails(drop)
    forgetPending(key => key !== threadKey(id))
    set(s => dropDeletedIn(s, id, rootOf))
    if (!expiring && (get().e2ee.shown[id] || get().e2ee.notes[id])) get().e2eeForget([id])
  }

  const queueMessage = (
    view: View | { kind: 'thread'; root: number; channelId: number | null },
    me: Me,
    content: string,
    pending: PendingUpload | null,
    p2pExpiresIn: number | null,
    reply: Replying | null = null,
    cards: RichEmbed[] = [],
    tempId = nextTempId(),
    prepare?: () => Promise<SendOpts>,
    noPreviews = false,
    encrypted = false,
    timer = 0
  ) => {
    home.ws.ensureConnected()
    const key = view.kind === 'thread' ? threadKey(view.root) : viewKey(view)
    const created = serverSeconds()
    enqueue({
      tempId,
      key,
      status: 'queued',
      pending,
      p2pExpiresIn,
      ...(encrypted ? { sealed: true } : {}),
      msg: {
        id: tempId,
        channel_id: view.kind === 'dm' ? null : view.channelId,
        dm_id: view.kind === 'dm' ? view.dmId : null,
        thread_root_id: view.kind === 'thread' ? view.root : null,
        author: me,
        content,
        created_at: created,
        reply_count: 0,
        media: null,
        embeds: [],
        no_previews: noPreviews || textOnlyDestination(get(), key),
        kind: 'user',
        call: null,
        reply_to: reply ? quoteOf(reply, me.username) : null,
        edited_at: null,
        forward: null,
        pin_message_id: null,
        pinned_at: null,
        poll: null,
        webhook: null,
        rich_embeds: cards,
        expires_at: timer ? created + timer : null,
      },
      send: async (opts, watch) => {
        const prepared = prepare ? await prepare() : opts
        const extra = {
          ...prepared,
          ...sendReply(reply),
          ...(cards.length ? { embeds: cards } : {}),
          ...(noPreviews ? { no_previews: true } : {}),
          ...(timer && view.kind === 'dm' ? { expires_in: timer } : {}),
        }
        if (view.kind === 'thread') return api.sendThreadMessage(view.root, content, extra)
        if (encrypted && view.kind === 'dm') {
          const dmId = view.dmId
          const file = pending ? await sealedUpload(pending, `d:${dmId}`, watch) : null
          return get().e2eeSendDm(
            dmId,
            content,
            reply?.message.id ?? null,
            e2ee =>
              api.sendDmMessage(dmId, '', {
                ...sendReply(reply),
                e2ee,
                ...(file?.key.media_id ? { media_id: file.key.media_id } : {}),
              }),
            { ...(file ? { file: file.key } : {}), ...(timer ? { exp: timer } : {}) }
          )
        }
        return view.kind === 'channel'
          ? api.sendChannelMessage(view.channelId, content, extra)
          : api.sendDmMessage(view.dmId, content, extra)
      },
    })
  }

  // The clock starts with the first receipt, including a WS event for an unopened channel.
  // Hold just ids and dates. A later edit, re-fetch or key opening may only shorten it.
  const deadlines = new Map<
    number,
    {
      first: number
      at: number
      root: number | null
      encrypted: boolean
      attachment?: string
    }
  >()
  // Future-dated sealed messages need a first receipt even before their signed
  // timer opens. Null marks a deletion so a stale page cannot bring a post back
  // or decrement a thread count again. Both caches hold only ids and dates.
  const recent = new Map<number, number | null>()
  const noteRecent = (id: number, first: number | null) => {
    recent.set(id, first)
    if (recent.size > 4096) recent.delete(recent.keys().next().value!)
  }
  let expiryWake: { at: number; cancel: () => void } | null = null
  let expiring = false
  const wakeAt = (at: number) => {
    if (!Number.isFinite(at) || (expiryWake && expiryWake.at <= at)) return
    expiryWake?.cancel()
    const cancel = onDeadline(acct.time, at, () => {
      expiryWake = null
      sweepExpired()
    })
    expiryWake = { at, cancel }
  }
  const remember = (m: Message): boolean => {
    if (m.id <= 0 || m.id >= OPT_BASE || (m.channel_id === null && m.dm_id === null)) return true
    const seen = recent.get(m.id)
    const known = deadlines.get(m.id)
    if (seen !== null && !known && m.expires_at == null && !m.e2ee) return true
    const now = Math.floor(acct.time.now() / 1000)
    const first = known?.first ?? seen ?? now
    const e = messageExpiry(m, first, m.e2ee ? sealedTimerOf(get(), m) : undefined)
    if (seen !== null && !e && !known) {
      if (m.e2ee && m.created_at > first && seen === undefined) noteRecent(m.id, first)
      return true
    }
    const at = seen === null ? now : Math.min(known?.at ?? Infinity, e?.at ?? Infinity)
    if (known?.at !== at) {
      deadlines.set(m.id, {
        first,
        at,
        root: m.thread_root_id,
        encrypted: !!m.e2ee,
        attachment: m.media?.id ?? known?.attachment,
      })
      wakeAt(at)
    }
    return at > now
  }
  const sweepExpired = () => {
    if (expiring) return
    expiring = true
    try {
      const now = Math.floor(acct.time.now() / 1000)
      let next = Infinity
      let refresh = false
      const sealed = []
      for (const [id, info] of deadlines) {
        if (info.at > now) {
          next = Math.min(next, info.at)
          continue
        }
        if (info.encrypted) sealed.push(id)
        dropDeleted(id, info.root, null)
        refresh = true
      }
      if (sealed.length) get().e2eeForget(sealed)
      if (refresh && get().me) readsHub.refreshUnreads()
      if (next !== expiryWake?.at) {
        expiryWake?.cancel()
        expiryWake = null
        wakeAt(next)
      }
    } finally {
      expiring = false
    }
  }

  // Follow received copies even when there is no mounted row (a search hit, pinned
  // post, background account or the first opening of a sealed envelope).
  const followMessages = (s: RChatState, prev: RChatState) => {
    updateSearchAccess(s, prev)
    if (expiring) return
    let due = false
    const see = (m: Message) => {
      if (!remember(m)) due = true
    }
    const opened = s.e2ee.shown !== prev.e2ee.shown
    if (s.messages !== prev.messages || opened)
      for (const [key, list] of Object.entries(s.messages)) {
        if (list === prev.messages[key] && !opened) continue
        for (const m of list) if (!opened || m.e2ee || list !== prev.messages[key]) see(m)
      }
    if (s.pins !== prev.pins || opened) s.pins?.list?.forEach(see)
    if (s.search.results !== prev.search.results || opened)
      for (const r of s.search.results) see(r.message)
    if (s.replying !== prev.replying || opened)
      for (const r of Object.values(s.replying)) see(r.message)
    if (s.panel?.kind === 'thread' && (s.panel !== prev.panel || opened)) see(s.panel.root)
    if (s.reactPicker && (s.reactPicker !== prev.reactPicker || opened)) see(s.reactPicker.message)
    if (s.activeDialog?.kind === 'poll_voters' && s.activeDialog !== prev.activeDialog)
      see(s.activeDialog.message)
    if (due || (expiryWake && expiryWake.at * 1000 <= acct.time.now())) sweepExpired()
  }

  const moveDmUp = (id: number, m?: Message) => {
    set(s => {
      const dms = m ? noteDmMessage(s.dms, id, m.id, m.created_at) : s.dms
      const dm = dms.find(d => d.id === id)
      return dm ? { dms: bumpFront(dms, dm, dmKey, isSelfDm) } : {}
    })
    pinSelf()
  }

  // Takes a closed DM out of the list and its pin, and leaves it if it is open here.
  const hideDm = (id: number) => {
    const dm = get().dms.find(d => d.id === id)
    if (dm) closedDms.set(id, { ...dm, closed: true })
    const layout = get().layout
    if (layout.dmPinned.includes(id)) saveLayout(noteSelfPin(unpinIn(layout, id), selfDmId(), id))
    dmGen += 1
    const reload = dmPager.removed()
    set(s => ({ dms: s.dms.filter(d => d.id !== id) }))
    if (reload) void get().loadMoreDms()
    const { view, dms } = get()
    if (view?.kind !== 'dm' || view.dmId !== id) return
    const next = dms.find(d => d.is_self) ?? dms[0]
    if (next) void get().openDm(next.id, 'replace')
    else clearView()
  }

  const reopenDm = async (id: number) => {
    const closed = closedDms.get(id)
    if (!closed || !get().me) return
    const at = sessionMark()
    const dm = await api.call(ops.open_dm, { body: { username: closed.other.username } })
    if (at !== sessionMark()) return
    closedDms.delete(id)
    set(s => ({ dms: bumpFront(s.dms, dm, dmKey, isSelfDm) }))
    pinSelf()
  }

  const bumpDm = (id: number, m?: Message) => {
    if (get().dms.some(d => d.id === id)) moveDmUp(id, m)
    else
      void get()
        .ensureDms([id])
        .then(inSession(() => moveDmUp(id, m)))
        .catch(() => {})
  }

  const setOlder = (key: string, state: OlderState) =>
    set(s => ({ older: { ...s.older, [key]: state } }))

  // When each channel the site admin opened as staff closes again.
  const staffEnds = new Map<number, Cancel>()

  const endStaffView = (channel: number, seconds: number) => {
    staffEnds.get(channel)?.()
    const ended = inSession(() => {
      staffEnds.delete(channel)
      const shut = staffEnded(get(), channel)
      const { panel } = get()
      const thread =
        shut.staffShut !== undefined &&
        panel?.kind === 'thread' &&
        panel.root.channel_id === channel
      set(thread ? { ...shut, panel: null } : shut)
    })
    staffEnds.set(channel, acct.time.after(seconds * 1000, ended))
  }

  const fetchPage = async (key: string, page: PageOpts): Promise<Message[]> => {
    const id = Number(key.slice(1))
    const before = get().view
    const thread = get().panel
    const visible = () =>
      before === get().view &&
      (key[0] !== 't' ||
        (get().panel?.kind === 'thread' &&
          thread?.kind === 'thread' &&
          (get().panel as typeof thread).root.id === id))
    try {
      if (key[0] !== 'd' && before?.kind === 'channel') {
        if (before === get().staffShut) throw new Ended()
        if (labelsOffline()) await get().discoverChannels(before.server, true)
        const target = instanceTarget(get(), before.server, before.channelId)
        if (
          !visible() ||
          (target ? !canView(target) : get().channelLabelEpoch > 0) ||
          (key[0] === 'c' && before.channelId !== id)
        )
          throw new Ended()
      }
      const fetch = () =>
        live(
          key[0] === 'c'
            ? api.channelMessages(id, page)
            : key[0] === 'd'
              ? api.dmMessages(id, page)
              : api.threadMessages(id, page)
        )
      const rows = await (VIEWED_HISTORY_ENABLED ? loadViewed(acct, key, fetch) : fetch())
      if (key[0] !== 'd') {
        if (!visible()) throw new Ended()
        readSlowMessages(acct, rows, offsetOf(clock))
      }
      return rows.filter(remember)
    } catch (e) {
      const channel = staffViewChannel(e)
      if (channel !== null) {
        if (visible()) set(s => staffAsked(s, channel))
        throw new Ended()
      }
      const { servers, view } = get()
      const server =
        key[0] === 'c'
          ? Object.values(servers).find(d => d.channels.some(c => c.id === id))?.name
          : key[0] === 'd'
            ? null
            : view?.kind === 'channel'
              ? view.server
              : null
      throw banCheck(e, server)
    }
  }

  const detached = (key: string) => get().newer[key]?.more === true

  const loadOlderFor = async (key: string) => {
    const cur = get().older[key]
    if (cur?.loading || cur?.more === false) return
    const first = (get().messages[key] ?? [])[0]
    if (!first) return
    if (!historyGen.has(key)) newHistory(key)
    const gen = historyGen.get(key)
    const current = () => historyGen.get(key) === gen
    setOlder(key, { more: true, loading: true })
    let older: Message[]
    try {
      older = await fetchPage(key, { before: first.id })
    } catch (e) {
      if (!current()) return
      setOlder(key, { more: true, loading: false })
      throw e
    }
    if (!current()) return
    const bounded = trimWindow(merge(get().messages[key] ?? [], historyRows(older)), 'oldest')
    if (bounded.trimmed) {
      newHistory(key)
      tails.delete(key)
    }
    set(s => ({
      messages: { ...s.messages, [key]: bounded.list },
      older: { ...s.older, [key]: { more: older.length === PAGE, loading: false } },
      ...(bounded.trimmed ? { newer: { ...s.newer, [key]: { more: true, loading: false } } } : {}),
    }))
    home.ws.groupEvents.loadedPage(bounded.list)
    askP2p(older)
  }

  const loadNewerFor = async (key: string) => {
    const cur = get().newer[key]
    if (!cur?.more || cur.loading) return
    const list = get().messages[key] ?? []
    const last = list[list.length - 1]
    if (!last) return
    if (!historyGen.has(key)) newHistory(key)
    const gen = historyGen.get(key)
    const current = () => historyGen.get(key) === gen
    set(s => ({ newer: { ...s.newer, [key]: { more: true, loading: true } } }))
    let newer: Message[]
    try {
      newer = await fetchPage(key, { after: last.id })
    } catch (e) {
      if (!current()) return
      set(s => ({ newer: { ...s.newer, [key]: { more: true, loading: false } } }))
      throw e
    }
    if (!current()) return
    const more = newer.length === PAGE
    const caught = more ? [] : takeTail(key, Math.max(last.id, ...newer.map(m => m.id)))
    const bounded = trimWindow(
      merge(get().messages[key] ?? [], historyRows([...newer, ...caught])),
      'newest'
    )
    if (bounded.trimmed) newHistory(key)
    set(s => ({
      messages: { ...s.messages, [key]: bounded.list },
      newer: keyed(s.newer, key, more ? { more: true, loading: false } : null),
      ...(bounded.trimmed ? { older: { ...s.older, [key]: { more: true, loading: false } } } : {}),
    }))
    home.ws.groupEvents.loadedPage(bounded.list)
    askP2p(newer)
  }

  const firstPage = (key: string, msgs: Message[], focus?: Focus) => {
    newHistory(key)
    touchView(key)
    const sorted = [...msgs].sort(byId)
    const caught = takeTail(key, (sorted[0]?.id ?? 1) - 1)
    const list = historyRows(merge(caught, sorted))
    set(s => ({
      messages: { ...s.messages, [key]: list },
      older: { ...s.older, [key]: { more: msgs.length === PAGE, loading: false } },
      newer: keyed(s.newer, key, null),
      stale: keyed(s.stale, key, null),
      ...(focus ? { focus: { ...s.focus, [key]: focus } } : {}),
    }))
    home.ws.groupEvents.loadedPage(list)
  }

  const windowPage = (
    key: string,
    msgs: Message[],
    at: number,
    focus: (sorted: Message[]) => Focus | null
  ) => {
    newHistory(key)
    touchView(key)
    const sorted = [...msgs].sort(byId)
    const edges = windowEdges(
      sorted.map(m => m.id),
      at,
      PAGE
    )
    const caught = edges.newer ? [] : takeTail(key, (sorted[0]?.id ?? 1) - 1)
    if (edges.newer) {
      const last = sorted.at(-1)?.id ?? 0
      const held = (tails.get(key) ?? []).filter(m => m.id > last)
      if (held.length) tails.set(key, held)
      else tails.delete(key)
    }
    const list = historyRows(merge(caught, sorted))
    set(s => ({
      messages: { ...s.messages, [key]: list },
      older: { ...s.older, [key]: { more: edges.older, loading: false } },
      newer: keyed(s.newer, key, edges.newer ? { more: true, loading: false } : null),
      stale: keyed(s.stale, key, null),
      focus: keyed(s.focus, key, focus(list)),
    }))
    home.ws.groupEvents.loadedPage(list)
  }

  const loadAround = async (
    key: string,
    at: number,
    focus: (sorted: Message[]) => Focus | null = () => ({ id: at, flash: true })
  ) => {
    const msgs = await headLoad(key, () => fetchPage(key, { around: at, limit: PAGE }))
    windowPage(key, msgs, at, focus)
    askP2p(msgs)
  }

  const LINK_CARDS_MAX = 500
  const LINK_BATCH_MAX = 50
  const LINK_BATCH_DELAY = 50
  const LINK_BATCH_FLIGHTS = 2
  const linkOrder = new Set<number>()
  const linkQueue = new Map<number, View | undefined>()
  const linkLoads = new Set<number>()
  let linkTimer: Cancel | null = null
  let linkFlights = 0
  let linkGen = 0

  const keepLinkCards = (cards: [number, MessageLocation | null][]) => {
    if (!cards.length) return
    set(s => {
      const next = { ...s.linkCards }
      for (const [id, card] of cards) {
        linkOrder.delete(id)
        linkOrder.add(id)
        next[id] = card
      }
      for (const old of linkOrder) {
        if (linkOrder.size <= LINK_CARDS_MAX) break
        linkOrder.delete(old)
        delete next[old]
      }
      return { linkCards: next }
    })
  }

  const keepLinkCard = (id: number, card: MessageLocation | null) => keepLinkCards([[id, card]])

  const reauthorLinkCards = (u: UserRef) =>
    set(s => {
      const hit = Object.entries(s.linkCards).filter(
        ([, card]) => card?.author.username === u.username
      )
      if (!hit.length) return {}
      const next = { ...s.linkCards }
      for (const [id, card] of hit) if (card) next[Number(id)] = { ...card, author: u }
      return { linkCards: next }
    })

  const dropLinkCards = (id?: number) => {
    linkGen += 1
    if (id === undefined) linkOrder.clear()
    else linkOrder.delete(id)
    set(s => {
      if (id === undefined) return Object.keys(s.linkCards).length ? { linkCards: {} } : {}
      if (!(id in s.linkCards)) return {}
      const { [id]: _, ...rest } = s.linkCards
      return { linkCards: rest }
    })
  }

  const queueLinkCards = () => {
    if (linkTimer === null && linkQueue.size && linkFlights < LINK_BATCH_FLIGHTS)
      linkTimer = acct.time.after(LINK_BATCH_DELAY, flushLinkCards)
  }

  // Visible message links resolve in batches of up to 50, at most two batches at a time.
  const flushLinkCards = () => {
    linkTimer = null
    while (linkQueue.size && linkFlights < LINK_BATCH_FLIGHTS) {
      const batch = [...linkQueue].slice(0, LINK_BATCH_MAX)
      for (const [id] of batch) linkQueue.delete(id)
      const allowed = (place: View | undefined) => {
        if (!place || place.kind === 'dm') return true
        const t = instanceTarget(get(), place.server, place.channelId)
        return !!t && canView(t)
      }
      const visible = batch.filter(([id, place]) => {
        if (allowed(place)) return true
        linkLoads.delete(id)
        return false
      })
      if (!visible.length) continue
      const ids = visible.map(([id]) => id)
      linkFlights += 1
      const gen = linkGen
      const at = sessionMark()
      const read = async () => {
        if (labelsOffline()) {
          const names = new Set(
            visible.flatMap(([, place]) => (place?.kind === 'channel' ? [place.server] : []))
          )
          await Promise.all([...names].map(name => get().discoverChannels(name, true)))
        }
        if (at !== sessionMark() || gen !== linkGen) return []
        const ready = visible.filter(([, place]) => allowed(place))
        const expected = Object.fromEntries(
          ready.flatMap(([id, place]) => (place ? [[id, viewKey(place)]] : []))
        )
        return ready.length
          ? api.call(ops.message_locations, {
              body: {
                ids: ready.map(([id]) => id),
                expected: Object.keys(expected).length ? expected : undefined,
              },
            })
          : []
      }
      void read()
        .then(
          found => found,
          e => (refused(e) ? [] : undefined)
        )
        .then(found => {
          if (at !== sessionMark()) return
          linkFlights -= 1
          for (const id of ids) linkLoads.delete(id)
          if (gen !== linkGen) for (const [id, place] of visible) get().resolveLinkCard(id, place)
          else if (found) {
            const byId = new Map(found.map(card => [card.id, card]))
            keepLinkCards(
              visible
                .filter(([, place]) => allowed(place))
                .map(([id]) => [id, byId.get(id) ?? null])
            )
          }
          queueLinkCards()
        })
    }
  }

  const refused = (e: unknown) => {
    const status = statusOf(e)
    return status !== null && status >= 400 && status < 500 && status !== 429
  }

  // Where a message is, through the same gate as reading it; null for every refusal.
  const locateMessage = async (id: number) => {
    try {
      return await live(api.call(ops.message_lookup, { path: { id }, query: { preview: false } }))
    } catch (e) {
      if (!refused(e)) throw e
      keepLinkCard(id, null)
      return null
    }
  }

  const openMessageAt = async (
    id: number,
    nav: Nav,
    current: () => boolean,
    place?: View,
    thread?: number | null | 'root'
  ) => {
    const loc = await locateMessage(id)
    if (!current()) return true
    if (!loc) return false
    // A link to a thread names its top-level root. Older DM reply links omitted that root.
    const openRoot = thread === 'root'
    const expected = openRoot ? null : thread
    const implicitDmRoot = place?.kind === 'dm' && thread === null
    if (expected !== undefined && !implicitDmRoot && expected !== loc.thread_root_id) return false
    const root = openRoot ? id : loc.thread_root_id
    if (place?.kind === 'dm' && loc.dm_id !== place.dmId) return false
    if (
      place?.kind === 'channel' &&
      (loc.channel_id !== place.channelId || loc.server !== place.server)
    )
      return false
    const switching = client.noticePending(acct)
    if (loc.dm_id !== null) {
      await openDmAt(loc.dm_id, root, id, nav, switching)
      return true
    }
    const { server, channel_id } = loc
    if (server === null || channel_id === null) return false
    const { guest, guestServers } = get()
    if (guest && !guestServers.includes(server)) {
      persistGuestServers([...guestServers, server])
      home.ws.subscribe([server])
    }
    await openChannelAt(server, channel_id, root, id, nav, switching)
    return true
  }

  // A file being attached as it leaves this device: without its photo details unless the
  // account keeps them. One that could not be made is tried again when it is asked for next.
  const leaving = new WeakMap<File, Promise<Cleaned<File>>>()
  const cleanOf = (file: File) => {
    let sent = leaving.get(file)
    if (!sent) {
      sent = cleanFile(file, keepsPhotoDetails(home, get().me?.username))
      sent.catch(() => leaving.delete(file))
      leaving.set(file, sent)
    }
    return sent
  }

  // Hashes of files being attached, started when the file is picked (see buildSendOpts).
  const attachHashes = new WeakMap<File, Promise<string>>()
  const hashOf = (file: Cleaned<File>) => {
    let hash = attachHashes.get(file)
    if (!hash) {
      hash = hashBlob(file)
      attachHashes.set(file, hash)
    }
    return hash
  }
  const warmHash = (file: File) =>
    void cleanOf(file)
      .then(hashOf)
      .catch(() => {})

  const p2pExpiry = (expiresIn: number | null | undefined) =>
    expiresIn == null ? null : Math.floor(acct.time.now() / 1000) + expiresIn

  // Seals the file of an encrypted message and uploads the ciphertext; its key goes into the
  // message.
  const sealedUpload = async (pending: PendingUpload, place: string, watch?: UploadWatch) => {
    if (pending.mode !== 'server') throw new Error("P2P files can't be encrypted yet")
    if (!get().settings.asset_uploads) throw new Error('File uploads are off for your account.')
    const max = uploadLimit(get(), limitsOf(get().instance).upload_bytes)
    const sent = await cleanOf(pending.file)
    const facts = await imageFacts(sent)
    const { sealed, key } = await sealFile(sent, facts ?? {})
    if (sealed.size > max) throw new Error(tooLargeText(max))
    const uploaded = await api.uploadSealed(sealed, place, watch)
    watch?.done()
    return { key: { ...key, media_id: uploaded.id } }
  }

  const buildSendOpts = async (
    pending: PendingUpload | null,
    p2pExpiresIn: number | null | undefined,
    watch?: UploadWatch
  ): Promise<{ opts: SendOpts; p2pId: string | null }> => {
    if (!pending) return { opts: {}, p2pId: null }
    const { file, spoiler, mode } = pending
    if (!attachModes(get().settings).includes(mode))
      throw new Error('This attachment method is off for your account.')
    const media_alt = altToSend(pending.alt)
    if (mode === 'p2p') {
      const relay = pending.relay ?? relayBook.prefs.choice
      await relayBook.check(relay)
      const id = newP2pId()
      const sent = await cleanOf(file)
      const sha256 = await hashOf(sent)
      await p2p.stage(id, sent, p2pExpiry(p2pExpiresIn), sha256, relay)
      return {
        opts: {
          media_spoiler: spoiler,
          ...(media_alt ? { media_alt } : {}),
          p2p: {
            filename: file.name,
            size: sent.size,
            mime: (file.type || 'application/octet-stream').slice(0, 255),
            sha256,
            p2p_id: id,
            expires_in_seconds: p2pExpiresIn ?? undefined,
          },
        },
        p2pId: id,
      }
    }
    const max = uploadLimit(get(), limitsOf(get().instance).upload_bytes)
    if (file.size > max) throw new Error(tooLargeText(max))
    const place = uploadPlace(pending.scope, root => {
      const panel = get().panel
      return panel?.kind === 'thread' && panel.root.id === root ? panel.root.channel_id : null
    })
    const keep = keepsPhotoDetails(home, get().me?.username)
    const uploaded = await api.uploadMedia(file, place, { keep, ...watch })
    watch?.done()
    return {
      opts: { media_id: uploaded.id, media_spoiler: spoiler, ...(media_alt ? { media_alt } : {}) },
      p2pId: null,
    }
  }

  // Per session: how far the server's clock runs ahead of this device, from sends it answered
  // quickly, so a send on its way shows the time the server will give it.
  let clock: number[] = []
  const serverSeconds = () => Math.floor((acct.time.now() + offsetOf(clock)) / 1000)

  // Per session: views where a send of mine waits for its answer. My messages arriving live there
  // meanwhile wait in the tail, so a confirmed send never shows beside its outbox row.
  let answering = new Set<string>()
  const waitsForSend = (key: string, m: Message) =>
    answering.has(key) && m.author.username === get().me?.username
  const heldBack = (key: string) => (holding(key) ? [] : takeTail(key, 0))

  const patchOutgoing = (key: string, tempId: number, status: OutgoingStatus, blocked?: string) =>
    set(s => {
      const list = s.outbox[key]
      if (!list) return {}
      return {
        outbox: {
          ...s.outbox,
          [key]: list.map(o => {
            if (o.tempId !== tempId) return o
            const { blocked: _, ...rest } = o
            return blocked === undefined ? { ...rest, status } : { ...rest, status, blocked }
          }),
        },
      }
    })

  // Per session: the uploads on their way, by the send they belong to. A send leaves the map
  // once its file is up: from then on it goes out whole.
  let uploads = new Map<number, AbortController>()

  const patchUpload = (key: string, tempId: number, upload: Outgoing['upload']) =>
    set(s => {
      const list = s.outbox[key]
      if (!list) return {}
      const withUpload = ({ upload: _, ...o }: Outgoing): Outgoing =>
        upload ? { ...o, upload } : o
      return {
        outbox: {
          ...s.outbox,
          [key]: list.map(o => (o.tempId === tempId ? withUpload(o) : o)),
        },
      }
    })

  // What follows the upload of the send `tempId`: its row shows each new percent.
  const watchUpload = (key: string, tempId: number): UploadWatch => {
    const stop = new AbortController()
    const mine = uploads
    mine.set(tempId, stop)
    let shown = -1
    return {
      signal: stop.signal,
      sent: (bytes, total) => {
        const upload = { sent: bytes, total }
        const percent = uploadPercent(upload)
        if (percent === shown || stop.signal.aborted || mine !== uploads) return
        shown = percent
        patchUpload(key, tempId, upload)
      },
      done: () => {
        if (mine.get(tempId) !== stop) return
        mine.delete(tempId)
        patchUpload(key, tempId, undefined)
      },
    }
  }

  // The send `tempId` goes out now: it takes the time, and the sends queued behind it go out no
  // earlier.
  const stampOutgoing = (key: string, tempId: number) => {
    const at = serverSeconds()
    const timed = (o: Outgoing) => ({ ...o, msg: { ...o.msg, created_at: at } })
    set(s => {
      const list = s.outbox[key]
      const head = list?.findIndex(o => o.tempId === tempId) ?? -1
      if (!list || head < 0) return {}
      return {
        outbox: {
          ...s.outbox,
          [key]: list.map((o, i) =>
            i === head
              ? { ...timed(o), status: 'sending' as const }
              : i > head && o.status === 'queued' && o.msg.created_at < at
                ? timed(o)
                : o
          ),
        },
      }
    })
  }

  // The scope is the view on screen, following its newest message.
  const watching = (scope: string) => {
    const view = shownView(acct, get().view)
    return (
      view !== null && viewKey(view) === scope && get().atBottom[scope] === true && inForeground()
    )
  }

  const readSent = (key: string, id: number) => {
    if (watching(key)) get().markRead(key, id)
    else set(s => ({ reads: { ...s.reads, [key]: ownRead(s.reads[key], id) } }))
  }

  const dropOutgoing = (map: Record<string, Outgoing[]>, key: string, tempId: number) => {
    const next = (map[key] ?? []).filter(o => o.tempId !== tempId)
    const outbox = { ...map }
    if (next.length) outbox[key] = next
    else delete outbox[key]
    return outbox
  }

  const drain = async (key: string) => {
    const mine = draining
    const sends = answering
    if (mine.has(key)) return
    mine.add(key)
    try {
      for (;;) {
        const head = (get().outbox[key] ?? [])[0]
        if (!head || head.status === 'failed') break
        stampOutgoing(key, head.tempId)
        let real: Message
        let sentAt = 0
        let post: ReturnType<typeof beginChannelPost> | undefined
        const watch = head.pending?.mode === 'server' ? watchUpload(key, head.tempId) : undefined
        try {
          post = beginChannelPost(
            acct,
            head.msg.channel_id === null ? key : 'c' + head.msg.channel_id
          )
          if (head.pending && textOnlyDestination(get(), head.pending.scope))
            throw new Error('This channel only accepts text')
          const built = head.sealed
            ? { opts: {}, p2pId: null }
            : await buildSendOpts(head.pending, head.p2pExpiresIn, watch)
          if (mine !== draining) return
          if (head.pending) stampOutgoing(key, head.tempId)
          const { opts } = built
          let { p2pId } = built
          sentAt = acct.time.now()
          sends.add(key)
          try {
            try {
              real = await head.send(opts, watch)
            } catch (e) {
              if (mine !== draining) throw e
              if (p2pId === null || !p2pIdTaken(e) || !head.pending || !opts.p2p) throw e
              // Someone posted our P2P id first: keep the file under a fresh one and try once more.
              p2p.removeFile(p2pId)
              const id: string = newP2pId()
              p2pId = id
              await p2p.stage(
                id,
                await cleanOf(head.pending.file),
                p2pExpiry(head.p2pExpiresIn),
                opts.p2p.sha256 ?? undefined,
                head.pending.relay ?? relayBook.prefs.choice ?? undefined
              )
              if (mine !== draining) throw new Ended('The session ended')
              real = await head.send({ ...opts, p2p: { ...opts.p2p, p2p_id: id } })
            }
          } catch (e) {
            if (p2pId !== null) p2p.removeFile(p2pId)
            throw e
          } finally {
            sends.delete(key)
          }
          if (mine !== draining) return
          if (p2pId !== null) {
            p2p.posted(p2pId, real.id, real.expires_at)
          }
        } catch (e) {
          if (mine !== draining) return
          watch?.done()
          // An upload the sender stopped: its row is gone, and the sends behind it go on.
          if (watch?.signal.aborted) {
            const held = heldBack(key)
            if (held.length) set(appendLive(key, held) ?? holdLive(key, held))
            settleSent(head.tempId, null, e)
            post?.failed(e)
            continue
          }
          const form = waitingForms.has(head.tempId)
          if (form) set(s => ({ outbox: dropOutgoing(s.outbox, key, head.tempId) }))
          else {
            const refused = refusalOf(e)
            patchOutgoing(
              key,
              head.tempId,
              'failed',
              refused.kind === 'blocked' ? (refused.ruleMessage ?? '') : undefined
            )
            for (const blocked of get().outbox[key] ?? []) {
              if (!waitingForms.has(blocked.tempId)) continue
              set(s => ({ outbox: dropOutgoing(s.outbox, key, blocked.tempId) }))
              settleSent(
                blocked.tempId,
                null,
                new Error('Retry the failed message in this conversation first.')
              )
            }
          }
          const held = heldBack(key)
          if (held.length) set(appendLive(key, held) ?? holdLive(key, held))
          settleSent(head.tempId, null, e)
          post?.failed(e)
          if (form) continue
          if (refusalOf(e).kind !== 'blocked') fail(e)
          break
        }
        if (mine !== draining) return
        watch?.done()
        const sample = clockSample(sentAt, acct.time.now(), real.created_at)
        if (sample !== null) clock = pushOffset(clock, sample)
        const visible = remember(real)
        if (visible && holding(key)) holdTail(key, real)
        const shown = [...(visible ? [real] : []), ...heldBack(key)].filter(remember)
        if (!visible) sweepExpired()
        const first = get().messages[key]?.length === 0 && get().older[key]?.more === false
        const next = holding(key) ? {} : (appendLive(key, shown, true) ?? holdLive(key, shown))
        set(s => ({ outbox: dropOutgoing(s.outbox, key, head.tempId), ...next }))
        settleSent(head.tempId, real)
        if (visible) hostedDelivered(acct, real, 'ack', first)
        post?.sent()
        if (key[0] !== 't') readSent(key, real.id)
      }
    } finally {
      mine.delete(key)
    }
  }

  // Whether the place `key` takes no files: a text-only channel, or one where you hold no Attach
  // files.
  const refusesFiles = (key: string) => {
    const s = get()
    const at = destinationChannel(s, key)
    return (
      at !== null &&
      (at.channel.text_only === true || !channelCan(s, at.server, at.channel.id).attach)
    )
  }

  const slowBlocked = (key: string) => {
    const waiting = hostedPostRefusal(get(), key, acct.time.now())
    if (waiting) toast(waiting.message)
    return waiting !== null
  }

  const enqueue = (o: Outgoing) => {
    set(s => ({ outbox: { ...s.outbox, [o.key]: [...(s.outbox[o.key] ?? []), o] } }))
    void drain(o.key)
  }

  const onReaction = (ev: Extract<WsEvent, { type: 'reaction_added' | 'reaction_removed' }>) => {
    const mine = get().me?.username === ev.username
    const key = reactorKey(ev.message_id, ev.emoji)
    const added = ev.type === 'reaction_added'
    const at = Math.floor(acct.time.now() / 1000)
    const before = findMessage(ev.message_id)
    forgetReactors(key)
    patchReactions(ev.message_id, m => {
      if (!mine || !reactionQueue.has(key) || ev.count === undefined)
        return withReaction(m, ev.emoji, added, mine, at, ev.count)
      const local = reacted(m, ev.emoji)
      const count = ev.count - (added ? 1 : 0) + (local ? 1 : 0)
      return withReaction(m, ev.emoji, local, true, at, count)
    })
    if (before && added)
      hostedReacted(acct, before, {
        via: 'event',
        actor: ev.username,
        emoji: ev.emoji,
        added,
        previous: reactionCount(before, ev.emoji),
        count: ev.count ?? null,
      })
  }

  let clipRevision = 0

  // The encrypted message a copy names, from the lists on this tab or its conversation.
  const sealedSource = async (clip: ForwardClip): Promise<Message | null> => {
    for (const list of Object.values(get().messages)) {
      const m = list?.find(x => x.id === clip.id)
      if (m?.e2ee) return m
    }
    const dm = /\/dm\/(\d+)\//.exec(clip.path ?? '')?.[1]
    if (!dm) return null
    const page = await fetchPage(`d${dm}`, { around: clip.id, limit: 1 }).catch(() => [])
    return page.find(x => x.id === clip.id && !!x.e2ee) ?? null
  }

  // Forwards an encrypted message: sealed again for an encrypted DM; anywhere else as a plain
  // copy the server checks against the message, once you agree the server will read it.
  const forwardSealed = (key: string, clip: ForwardClip) => {
    const id = Number(key.slice(1))
    if (!Number.isSafeInteger(id) || (key[0] !== 'c' && key[0] !== 'd')) {
      toast("Encrypted messages can't be forwarded into threads.")
      return
    }
    const to = key[0] === 'd' ? { kind: 'dm' as const, id } : { kind: 'channel' as const, id }
    const run = async () => {
      try {
        const m = await sealedSource(clip)
        if (!m) throw new Error('Open the message again to forward it.')
        await get().e2eeForward(m, to, clip.include_attachments !== false)
        if (get().forwardClip === clip) saveForward(null)
        toast('Forwarded')
      } catch (e) {
        toast(e instanceof Error ? e.message : String(e))
      }
    }
    if (get().e2eeForwardMode(to) === 'encrypted') void run()
    else
      get().askConfirm({
        title: 'Forward without encryption?',
        body: 'The server will be able to read it.',
        confirm: 'Forward',
        action: () => void run(),
      })
  }

  const prepareForward = (m: Message, stage: (clip: ForwardClip) => void) => {
    const state = get()
    const { me, guest } = state
    if (!me || guest || !canForward(m)) return
    const mark = sessionMark()
    const server = m.channel_id == null ? undefined : sourceServer(state, m.channel_id)
    const path = messageLinkUrl(m, server ?? null, '')
    const clip = { ...clipOf(m, server), ...(path ? { path } : {}) }
    const ready = (quoted?: ForwardClip['source']) => {
      if (
        mark !== sessionMark() ||
        get().me?.username !== me.username ||
        !sourceForwards(get(), clip.source, acct) ||
        sourceAccess(get(), clip.source, undefined, acct) === 'hidden' ||
        (quoted && sourceAccess(get(), quoted, undefined, acct) !== 'open')
      )
        return
      stage(quoted ? { ...clip, quoted } : clip)
    }
    const known = quoteSource(state, m)
    const id = m.forward?.source_id
    if (!id || known) ready(known)
    else
      void locateOnce(acct, id)
        .then(
          inSession(async () => {
            const found = locatedNow(acct, id)
            if (!found) return
            const origin = locatedQuote(found)
            if (origin.kind === 'channel' && origin.server)
              await get().discoverChannels(origin.server)
            ready(origin)
          })
        )
        .catch(() => {})
  }

  const trimWindows = () => {
    stopSearch()
    heads = new Map()
    historyGen.clear()
    tails.clear()
    views.clear()
    reactorCache.clear()
    linkQueue.clear()
    linkLoads.clear()
    linkOrder.clear()
    linkGen++
  }
  const forget = () => {
    trimWindows()
    expiryWake?.cancel()
    expiryWake = null
    deadlines.clear()
    recent.clear()
    dmPager.reset(null)
    closedDms.clear()
    quotes.clear()
    quoteReads.clear()
    rereads.clear()
    for (const id of [...sentWaiters.keys()]) settleSent(id, null)
    quoteGen += 1
    draining = new Set()
    for (const upload of uploads.values()) upload.abort()
    uploads = new Map()
    clock = []
    answering = new Set()
    reactionQueue = new Map()
    pendingEmbeds.clear()
    linkFlights = 0
  }

  const actions: Pick<
    RChatState,
    | 'setDraft'
    | 'startDm'
    | 'messageUser'
    | 'loadMoreDms'
    | 'ensureDms'
    | 'closeDm'
    | 'receivedAt'
    | 'sendMessage'
    | 'postText'
    | 'editText'
    | 'startReply'
    | 'cancelReply'
    | 'copyForward'
    | 'clearForward'
    | 'setForwardShowSource'
    | 'setForwardAttachments'
    | 'copyForwardClip'
    | 'copyPlaceClip'
    | 'forwardLinkPath'
    | 'forwardCopiedLink'
    | 'alertFrom'
    | 'openPins'
    | 'closePins'
    | 'openThreads'
    | 'closeThreads'
    | 'pinMessage'
    | 'openPinned'
    | 'unpinMessage'
    | 'sendForward'
    | 'openForward'
    | 'openMessage'
    | 'resolveLinkCard'
    | 'startEdit'
    | 'setEditText'
    | 'cancelEdit'
    | 'saveEdit'
    | 'editLast'
    | 'sedEdit'
    | 'removeEmbed'
    | 'setPreviewsHidden'
    | 'toggleReplyMention'
    | 'setAtBottom'
    | 'retryOutgoing'
    | 'cancelOutgoing'
    | 'editOutgoing'
    | 'loadOlder'
    | 'loadNewer'
    | 'jumpTo'
    | 'jumpToUnread'
    | 'jumpToPresent'
    | 'confirmStaffView'
    | 'closeStaffAsk'
    | 'askStaffView'
    | 'dismissUnread'
    | 'clearFocus'
    | 'openResult'
    | 'openPing'
    | 'uploadFile'
    | 'toggleSpoiler'
    | 'setUploadAlt'
    | 'setEditAlt'
    | 'toggleUploadMode'
    | 'loadOlderThread'
    | 'loadNewerThread'
    | 'sendThreadMessage'
    | 'searchRun'
    | 'deleteMessage'
    | 'deleteMedia'
    | 'deleteEmbed'
    | 'toggleReaction'
    | 'loadReactors'
  > = {
    setDraft: (key, text) => set(s => ({ drafts: keyed(s.drafts, key, text || null) })),

    startDm: (username, nav = 'push') =>
      act(async () => {
        const dm = await live(api.call(ops.open_dm, { body: { username } }))
        set(s => ({ dms: bumpFront(s.dms, dm, dmKey, isSelfDm) }))
        pinSelf()
        await get().openDm(dm.id, nav)
      }),

    messageUser: (username, content) =>
      act(async () => {
        const { me, settings } = get()
        if (!me) throw new Error(`${accountPrompt(settings)} to send messages`)
        const line = content.trim() && dmWriteBlock(get(), username)
        if (line) throw new Error(line)
        const at = sessionMark()
        const dm = await api.call(ops.open_dm, { body: { username } })
        if (at !== sessionMark()) return
        set(s => ({ dms: bumpFront(s.dms, dm, dmKey, isSelfDm) }))
        pinSelf()
        await get().openDm(dm.id)
        const author = get().me
        if (at === sessionMark() && content.trim() && author)
          queueMessage({ kind: 'dm', dmId: dm.id }, author, content, null, null)
      }),

    loadMoreDms: () =>
      act(async () => {
        if (!get().me) return
        askDms()
        if (get().dmsMore) await dmPager.load()
      }),

    ensureDms: async ids => {
      if (!get().me) return
      const at = sessionMark()
      const have = new Set(get().dms.map(d => d.id))
      const missing = [...new Set(ids)].filter(id => Number.isSafeInteger(id) && !have.has(id))
      for (let i = 0; i < missing.length; i += LIST_MAX) {
        const batch = missing.slice(i, i + LIST_MAX)
        const found = await settled(
          () => dmGen,
          () => api.dmsById(batch, at)
        )
        if (at !== sessionMark()) return
        for (const d of found) {
          if (d.closed) closedDms.set(d.id, d)
          else closedDms.delete(d.id)
        }
        set(s => ({
          dms: appendUnique(
            s.dms,
            found.filter(d => !d.closed),
            dmKey
          ),
        }))
        pinSelf()
      }
    },

    closeDm: id =>
      act(async () => {
        if (!get().me) return
        const at = sessionMark()
        hideDm(id)
        try {
          await api.call(ops.close_dm, { path: { id } })
        } catch (e) {
          if (at !== sessionMark()) return
          closedDms.delete(id)
          await get()
            .ensureDms([id])
            .catch(() => {})
          throw e
        }
      }),

    postText: async (view, root, content, target) => {
      const s = get()
      if (!s.me || s.guest) throw new Error("You can't send messages here")
      const key = root === null ? viewKey(view) : threadKey(root)
      const refusal = hostedPostRefusal(s, viewKey(view), acct.time.now())
      if (refusal) throw refusal
      if (s.outbox[key]?.some(o => o.status === 'failed'))
        throw new Error('Retry the failed message in this conversation first.')
      const mode = textPost(s, view, root)
      if (!mode) throw new Error('Open the conversation to confirm sending.')
      const reply = target ? { message: target, mention: mentionsBy(target, s.me.username) } : null
      const id = nextTempId()
      const delivered = sentAs(id, true)
      queueMessage(
        root === null
          ? view
          : { kind: 'thread', root, channelId: view.kind === 'channel' ? view.channelId : null },
        s.me,
        content,
        null,
        null,
        reply,
        [],
        id,
        undefined,
        true,
        mode.encrypted,
        mode.timer
      )
      const sent = await delivered
      if (!sent) throw new Error('The message was not sent')
      return sent
    },

    receivedAt: id => deadlines.get(id)?.first ?? recent.get(id) ?? undefined,
    sendMessage: (content, p2pExpiresIn, p2pRelay, cards = [], noPreviews = false, encrypted) => {
      const { view, me } = get()
      if (!view || !me) return
      const key = viewKey(view)
      if (slowBlocked(key)) return
      const held = textOnlyDestination(get(), key) ? null : (get().pending[key] ?? null)
      const pending = held && p2pRelay !== undefined ? { ...held, relay: p2pRelay } : held
      if (!content.trim() && !pending && !cards.length) return
      const reply = get().replying[key] ?? null
      set(s => ({ pending: keyed(s.pending, key, null), replying: keyed(s.replying, key, null) }))
      clearAnchor(key)
      if (detached(key)) void get().jumpToPresent(key)
      queueMessage(
        view,
        me,
        content,
        pending,
        p2pExpiresIn ?? null,
        reply,
        encrypted ? [] : cards,
        undefined,
        undefined,
        noPreviews || !!encrypted,
        !!encrypted && view.kind === 'dm',
        view.kind === 'dm' ? timerFor(get().dmTimers, hostedTimerKey(view.dmId)) : 0
      )
    },

    startReply: (key, m) => {
      const username = get().me?.username
      if ((!username && !get().guest) || !draftSwitches(get(), key).part('replies')) return
      const mention = !!username && mentionsBy(m, username)
      if (m.e2ee && m.dm_id !== null && get().e2ee.device) get().e2eeDmLock(m.dm_id, true)
      set(s => ({
        replying: { ...s.replying, [key]: { message: m, mention } },
        composerFocus: { key, n: (s.composerFocus?.n ?? 0) + 1 },
      }))
    },

    cancelReply: key => set(s => ({ replying: keyed(s.replying, key, null) })),

    copyForward: m => {
      const before = get().forwardClip
      const intent = ++clipRevision
      prepareForward(m, clip => {
        if (intent !== clipRevision || get().forwardClip !== before) return
        saveForward(clip)
        toast('Message copied for forwarding')
      })
    },
    copyPlaceClip: (address, message, identity) => {
      const path = clipPath(address)
      const { me, guest } = get()
      if (!path || (!me && !guest)) return
      const intent = ++clipRevision
      const link: LinkClip = { kind: 'link', path, ...(identity ? { identity } : {}) }
      saveForward(link)
      if (!me || guest || !message) return
      const attach = (copy: ForwardClip) => {
        if (intent === clipRevision && get().forwardClip === link && clipAllowed(get(), copy, acct))
          saveForward({ ...link, message: { ...copy, path } })
      }
      const take = (source: Message | ForwardClip | undefined) => {
        if (!source || intent !== clipRevision || get().forwardClip !== link) return
        if ('channel_id' in source) prepareForward(source, attach)
        else attach(source)
      }
      if (typeof message === 'function') void message().then(take, () => {})
      else take(message)
    },
    forwardCopiedLink: () => {
      const link = get().forwardClip
      if (link?.kind !== 'link' || !link.message || !clipAllowed(get(), link.message, acct)) return
      if (link.message.p2p) {
        const actor = acct.identities.viewed()
        const place = parsePlaceLink(acct.shareOrigin + link.path, [acct.shareOrigin])
        if (!actor || place?.kind !== 'peer' || !place.event) return
        const state = actor.useP2p.getState()
        if (
          (place.ch && !actor.peerVisible(state, place.room, place.ch)) ||
          !peerPlaceLabel(state, place, actor.eventPlace(place.event))
        )
          return
      }
      clipRevision++
      saveForward({ ...link.message, path: link.path })
    },
    forwardLinkPath: async clip => {
      const current = () => get().forwardClip === clip && clipAllowed(get(), clip, acct)
      if (!current()) return null
      if (clip.path) return clip.path
      // Earlier device records contain the source message but may omit its place address.
      if (clip.p2p) {
        const actor = acct.identities.get(
          clip.source && 'identity' in clip.source ? clip.source.identity : undefined
        )
        const held = actor && clip.ev ? await actor.locateEvent(clip.ev) : null
        return held && clip.ev && current()
          ? placeShareUrl('', { kind: 'peer', room: held.room, ch: held.ch, event: clip.ev })
          : null
      }
      const found = await locateMessage(clip.id)
      return found && current() ? messageLinkUrl({ ...found, id: clip.id }, found.server, '') : null
    },
    clearForward: () => {
      clipRevision++
      saveForward(null)
    },

    setForwardShowSource: (key, on) =>
      set(s => (activeForward(s.forwardClip) ? { forwardShowSource: { key, on } } : {})),

    setForwardAttachments: include => {
      const { forwardClip, forwardShowSource } = get()
      const clip = activeForward(forwardClip)
      if (clip?.has_media) {
        saveForward(
          { ...clip, include_attachments: include ? undefined : false },
          forwardShowSource,
          true
        )
      }
    },

    copyForwardClip: clip => {
      const { me, guest } = get()
      if (!me || guest || !clipAllowed(get(), clip, acct)) return
      clipRevision++
      saveForward(clip)
      toast('Message copied for forwarding')
    },

    alertFrom: alert => alertUser(alert),

    openPins: () => {
      const { view } = get()
      if (!view) return
      const key = viewKey(view)
      set({ pins: { key, list: null, failed: false }, threads: null, contextMenu: null })
      loadPins(key)
    },

    closePins: () => set(s => (s.pins ? { pins: null } : {})),

    openThreads: () => {
      const { view } = get()
      if (view) set({ threads: viewKey(view), pins: null, contextMenu: null })
    },

    closeThreads: () => set(s => (s.threads ? { threads: null } : {})),

    pinMessage: (id, checked = false) =>
      act(async () => {
        const m = findMessage(id)
        if (m && draftSwitches(get(), messageKey(m.channel_id, m.dm_id)).part('pins') === null)
          return
        await live(api.call(ops.pin_message, { path: { id } }))
        patchReactions(id, m =>
          m.pinned_at ? m : withPinnedAt(m, Math.floor(acct.time.now() / 1000))
        )
      }, checked),

    openPinned: (key, id) =>
      act(async () => {
        if (!(get().messages[key] ?? []).some(m => m.id === id)) {
          const probe = await fetchPage(key, { around: id, limit: 1 })
          if (probe[0]?.id !== id) {
            toast("You can't open this message")
            return
          }
        }
        await get().jumpTo(key, id)
      }),

    unpinMessage: id =>
      act(async () => {
        await live(api.call(ops.unpin_message, { path: { id } }))
        setPinned(id, null)
      }),

    sendForward: (key, showSource, options) => {
      const { me, guest, forwardClip } = get()
      const clip = activeForward(forwardClip)
      if (
        !me ||
        guest ||
        !clip ||
        !clipAllowed(get(), clip, acct) ||
        !draftSwitches(get(), key).part('forwarding') ||
        (textOnlyDestination(get(), key) &&
          !clip.p2p &&
          ((clip.has_media && clip.include_attachments !== false) || clip.has_poll)) ||
        (!clip.p2p && clip.has_poll && draftSwitches(get(), key).part('polls') === null) ||
        forwardPending(get().outbox[key], clip.id) ||
        slowBlocked(key)
      )
        return
      if (clip.e2ee) return forwardSealed(key, clip)
      if (clip.p2p) {
        const { view, panel } = get()
        if (!view || options?.signal?.aborted) return
        const root =
          panel?.kind === 'thread' && threadKey(panel.root.id) === key ? panel.root : null
        if (
          root
            ? view.kind === 'channel'
              ? root.channel_id !== view.channelId
              : root.dm_id !== view.dmId
            : viewKey(view) !== key
        )
          return
        const target = root
          ? { kind: 'thread' as const, root: root.id, channelId: root.channel_id }
          : view
        if (clip.has_media && options?.exportFiles === true) {
          const session = sessionMark()
          const shown = client.shownVersion()
          return import('../peer_forward_export')
            .then(({ exportPeerFiles }) =>
              exportPeerFiles(
                acct,
                clip,
                view,
                root?.id ?? null,
                me.username,
                session,
                shown,
                async (body, prepare) => {
                  if (get().outbox[key]?.some(o => o.status === 'failed'))
                    throw new Error('Retry the failed message in this conversation first.')
                  const tempId = nextTempId()
                  const delivered = sentAs(tempId, true)
                  queueMessage(target, me, body, null, null, null, [], tempId, prepare)
                  if (!(await delivered)) throw new Error('The message was not sent')
                },
                options.signal
              )
            )
            .then(sent => {
              if (sent && get().forwardClip === clip) saveForward(null)
              return sent
            })
            .catch((error: unknown) => {
              if (
                !session.aborted &&
                !options.signal?.aborted &&
                get().forwardClip === clip &&
                client.shownVersion() === shown &&
                !(error instanceof DOMException && error.name === 'AbortError')
              )
                toast(error instanceof Error ? error.message : 'The files could not be sent.')
              return false
            })
        }
        const body = clip.body ?? clip.snippet
        if (!body.trim()) {
          toast(FORWARD_NO_TEXT)
          return
        }
        queueMessage(target, me, body, null, null)
        saveForward(null)
        return
      }
      const omitting = clip.include_attachments === false
      const supported = () => get().instance?.features?.forward_attachment_choice === true
      if (omitting && !supported()) {
        toast(FORWARD_FILES_UNSUPPORTED)
        return
      }
      const id = Number(key.slice(1))
      const kind = key[0]
      if (!Number.isSafeInteger(id) || !'cdt'.includes(kind)) return
      const s = get()
      const target =
        kind === 'c'
          ? {
              text: `Forwarded to #${
                Object.values(s.servers)
                  .flatMap(d => d.channels)
                  .find(c => c.id === id)?.name ?? 'channel'
              }`,
            }
          : kind === 'd'
            ? {
                text: 'Forwarded to',
                name: s.dms.find(d => d.id === id)?.other.display_name ?? 'direct message',
              }
            : { text: 'Forwarded to the thread' }
      home.ws.ensureConnected()
      if (kind !== 't') clearAnchor(key)
      if (detached(key)) void get().jumpToPresent(key)
      const tempId = nextTempId()
      const opts = {
        forward_of: clip.id,
        ...(omitting ? { include_attachments: false } : {}),
        ...(showSource === undefined ? {} : { show_source: showSource }),
      }
      enqueue({
        tempId,
        key,
        status: 'queued',
        pending: null,
        p2pExpiresIn: null,
        msg: {
          id: tempId,
          expires_at: null,
          channel_id: slowChannelId(get(), key),
          dm_id: kind === 'd' ? id : null,
          thread_root_id: kind === 't' ? id : null,
          author: me,
          content: clip.snippet,
          created_at: serverSeconds(),
          reply_count: 0,
          media: null,
          embeds: [],
          kind: 'user',
          call: null,
          reply_to: null,
          forward: {
            author: clip.author,
            created_at: clip.created_at,
            source_id: clip.id,
            origin: null,
            dropped: null,
            origin_channel: null,
            origin_channel_id: null,
            origin_server: null,
            origin_server_channel: null,
            post_title: null,
          },
          edited_at: null,
          pin_message_id: null,
          pinned_at: null,
          poll: null,
          webhook: null,
        },
        send: () => {
          if (omitting && !supported()) return Promise.reject(new Error(FORWARD_FILES_UNSUPPORTED))
          return kind === 'c'
            ? api.sendChannelMessage(id, '', opts)
            : kind === 'd'
              ? api.sendDmMessage(id, '', opts)
              : api.sendThreadMessage(id, '', opts)
        },
      })
      void sentAs(tempId).then(sent => {
        if (!sent) return
        if (get().forwardClip === clip) saveForward(null)
        toast(target.text, target.name)
      })
    },

    openForward: m => {
      const fwd = m.forward
      return fwd ? get().openMessage(fwd.source_id) : Promise.resolve()
    },

    openMessage: (id, nav = 'push', place, thread) =>
      act(async () => {
        const current = navigationIntent()
        if (place?.kind === 'channel') {
          await get().discoverChannels(place.server, labelsOffline())
          if (!current()) return
          const target = instanceTarget(get(), place.server, place.channelId)
          if (!target || (!canView(target) && !(await requestViewing(target)))) return
        }
        if (current() && !(await openMessageAt(id, nav, current, place, thread)))
          toast("You can't open this message")
      }),

    resolveLinkCard: (id, place) => {
      if (id in get().linkCards || linkLoads.has(id)) return
      linkLoads.add(id)
      linkQueue.set(id, place)
      queueLinkCards()
    },

    editText: async (message, content) => {
      const off = editOff(messageKey(message.channel_id, message.dm_id))
      if (off) throw new Error(off)
      applyUpdated(await live(api.editMessage(message.id, content)))
    },

    startEdit: (key, m) => {
      const { me, guest } = get()
      if (guest || !me || m.author.username !== me.username || m.kind !== 'user' || m.forward)
        return
      if (!describable(m.media) && editOff(key)) return
      const sealed = m.e2ee ? sealedTextOf(get(), m) : m.content
      if (sealed === null || (m.e2ee && !sealedEditable(get(), m))) return
      set({
        editing: {
          key,
          id: m.id,
          text: sealed,
          ...(describable(m.media) ? { alt: m.media?.alt ?? '' } : {}),
        },
      })
    },

    setEditText: text => set(s => (s.editing ? { editing: { ...s.editing, text } } : {})),

    setEditAlt: alt =>
      set(s =>
        s.editing && s.editing.alt !== undefined ? { editing: { ...s.editing, alt } } : {}
      ),

    cancelEdit: refocus => {
      const ed = get().editing
      if (!ed) return
      set(s => ({
        editing: null,
        ...(refocus ? { composerFocus: { key: ed.key, n: (s.composerFocus?.n ?? 0) + 1 } } : {}),
      }))
    },

    saveEdit: refocus => {
      const ed = get().editing
      if (!ed) return
      const m = findMessage(ed.id)
      if (!m) {
        set({ editing: null })
        fail(new Error('This message is no longer here'))
        return
      }
      const text = ed.text
      if (m.e2ee) {
        const before = sealedTextOf(get(), m)
        if (before === null) return
        if (text !== before && editOff(ed.key)) return
        if (!text.trim()) {
          confirmDeleteMessage(m.id)
          return
        }
        if (charCount(text) > messageLimit(get(), limitsOf(get().instance).message_chars)) return
        get().cancelEdit(refocus)
        if (text === before) return
        get()
          .e2eeEdit(m, text)
          .then(saved => applyUpdated(saved))
          .catch(e => {
            if (!(e instanceof Ended)) fail(e)
          })
        return
      }
      if (text !== m.content && editOff(ed.key)) return
      if (!text.trim() && !attached(m)) {
        confirmDeleteMessage(m.id)
        return
      }
      if (
        text !== m.content &&
        charCount(text) > messageLimit(get(), limitsOf(get().instance).message_chars)
      )
        return
      if (ed.alt !== undefined && altError(ed.alt)) return
      const alt =
        ed.alt !== undefined && altText(ed.alt) !== (m.media?.alt ?? null)
          ? altText(ed.alt)
          : undefined
      get().cancelEdit(refocus)
      if (text === m.content && alt === undefined) return
      const edited_at = Math.floor(acct.time.now() / 1000)
      patchReactions(m.id, x => ({ ...x, content: text, edited_at }))
      live(api.editMessage(m.id, text, alt))
        .then(saved => {
          if (findMessage(m.id)?.content === text) applyUpdated(saved)
        })
        .catch(e => {
          if (e instanceof Ended) return
          patchReactions(m.id, x =>
            x.content === text ? { ...x, content: m.content, edited_at: m.edited_at } : x
          )
          if (refusalOf(e).kind === 'blocked' && !get().editing) set({ editing: ed })
          fail(e)
        })
    },

    editLast: key => {
      if (editOff(key)) return false
      const ed = get().editing
      if (ed && liveKey(ed.key)) {
        set({ editing: { ...ed, focus: (ed.focus ?? 0) + 1 } })
        return true
      }
      const was = ed && findMessage(ed.id)
      if (ed && ed.text !== (was?.e2ee ? sealedTextOf(get(), was) : was?.content)) {
        fail(new Error('Finish your other edit first'))
        return true
      }
      const m = editTarget(key)
      if (!m) return false
      get().startEdit(key, m)
      return get().editing?.id === m.id
    },

    setPreviewsHidden: (id, hidden) =>
      act(async () => {
        applyUpdated(
          await live(api.call(ops.edit_message, { path: { id }, body: { embeds_hidden: hidden } }))
        )
      }),

    removeEmbed: (m, index) =>
      act(async () => {
        const list = cardsOf(m)
        if (index < 0 || index >= list.length) return
        const left = list.filter((_, i) => i !== index)
        if (!left.length && !m.content.trim() && !attached(m)) throw new Error(EMPTY_LEFT)
        await live(api.call(ops.delete_rich_embed, { path: { id: m.id, index }, body: list }))
        patchReactions(m.id, x => (cardsOf(x) === list ? withoutCard(x, index) : x))
      }),

    sedEdit: async (key, sed) => {
      const off = editOff(key)
      if (off) {
        fail(new Error(off))
        return false
      }
      const sending = (get().outbox[key] ?? []).at(-1)
      if (sending) {
        if (sending.status === 'failed') {
          fail(new Error('Your last message was not sent'))
          return false
        }
        if (applySed(sending.msg.content, sed) === null) {
          fail(new Error('No match in your last message'))
          return false
        }
        const at = sessionMark()
        const sent = await sentAs(sending.tempId)
        if (at !== sessionMark()) return false
        if (!sent) {
          fail(new Error('Your last message was not sent'))
          return false
        }
        return sedOn(sent, sed)
      }
      const m = editTarget(key)
      if (!m) {
        fail(new Error('You have no message here to edit'))
        return false
      }
      return sedOn(m, sed)
    },

    toggleReplyMention: key => {
      const cur = get().replying[key]
      const username = get().me?.username
      if (!cur || !username) return
      const mention = !cur.mention
      set(s => ({ replying: { ...s.replying, [key]: { ...cur, mention } } }))
      // A choice made against what the author asked says nothing of the replier's own habit.
      if (replyPreference(cur.message.author.reply_preference) === null)
        replyMentionSetting.write(home, mention, username)
    },

    setAtBottom: (key, v) =>
      set(s => (s.atBottom[key] === v ? {} : { atBottom: { ...s.atBottom, [key]: v } })),

    retryOutgoing: (key, tempId) => {
      const message = get().outbox[key]?.find(o => o.tempId === tempId)?.msg
      if (slowBlocked(message?.channel_id == null ? key : 'c' + message.channel_id)) return
      patchOutgoing(key, tempId, 'queued')
      void drain(key)
    },

    cancelOutgoing: (key, tempId) => {
      const row = get().outbox[key]?.find(o => o.tempId === tempId)
      const upload = uploads.get(tempId)
      // A send whose file is up is on its way whole: nothing is left to stop.
      if (row?.status === 'sending' && !upload) return
      upload?.abort()
      set(s => ({ outbox: dropOutgoing(s.outbox, key, tempId) }))
      settleSent(tempId, null)
      void drain(key)
    },

    editOutgoing: (key, tempId) => {
      const o = get().outbox[key]?.find(x => x.tempId === tempId)
      if (!o) return
      const draft = get().drafts[key]
      const text = draft ? `${o.msg.content}\n${draft}` : o.msg.content
      set(s => ({
        drafts: keyed(s.drafts, key, text || null),
        composerFocus: { key, n: (s.composerFocus?.n ?? 0) + 1 },
      }))
      get().cancelOutgoing(key, tempId)
    },

    loadOlder: () =>
      act(async () => {
        const { view } = get()
        if (view) await loadOlderFor(viewKey(view))
      }),

    loadNewer: () =>
      act(async () => {
        const { view } = get()
        if (view) await loadNewerFor(viewKey(view))
      }),

    jumpTo: (key, id, flash = true) =>
      act(async () => {
        if (key === threadKey(id) || (get().messages[key] ?? []).some(m => m.id === id)) {
          set(s => ({ focus: { ...s.focus, [key]: { id, flash } } }))
          return
        }
        await loadAround(key, id, () => ({ id, flash }))
      }),

    jumpToUnread: () =>
      act(async () => {
        const { view } = get()
        if (!view) return
        const key = viewKey(view)
        const anchor = get().unreadAnchor[key] ?? 0
        if (anchor <= 0) return
        await loadAround(key, anchor, sorted => ({
          id: sorted.find(m => m.id > anchor)?.id ?? anchor,
          flash: false,
        }))
      }),

    jumpToPresent: key =>
      act(async () => {
        const msgs = await headLoad(key, () => fetchPage(key, {}))
        firstPage(key, msgs, { id: null, flash: false })
        askP2p(msgs)
      }),

    confirmStaffView: async (reauth, reason) => {
      const channel = get().staffAsk
      if (channel === null) return
      const { remaining } = await live(
        api.call(ops.admin_staff_view, {
          path: { id: channel },
          body: { reauth },
          headers: staffReasonHeader(reason) ?? {},
        })
      )
      endStaffView(channel, remaining)
      set(s => staffOpened(s, channel))
      const { view, panel } = get()
      if (view?.kind !== 'channel' || view.channelId !== channel) return
      void get().jumpToPresent(viewKey(view))
      if (panel?.kind === 'thread') void get().jumpToPresent(threadKey(panel.root.id))
    },

    closeStaffAsk: () => set({ staffAsk: null }),

    askStaffView: channel => set(s => staffAsked(s, channel)),

    dismissUnread: key => {
      clearAnchor(key)
      const s = get()
      const latest = Math.max(s.reads[key]?.latest ?? 0, s.messages[key]?.at(-1)?.id ?? 0)
      if (latest > 0) s.markRead(key, latest)
    },

    clearFocus: key => set(s => (s.focus[key] ? { focus: keyed(s.focus, key, null) } : {})),

    openResult: result =>
      act(async () => {
        const { message, server } = result
        const { channel_id, thread_root_id, id } = message
        if (channel_id === null) return
        await openChannelAt(server, channel_id, thread_root_id, id)
      }),

    openPing: (ping, switching) =>
      act(async () => {
        const id = Number(ping.scope.slice(1))
        if (ping.scope[0] === 'c') {
          if (ping.server !== null)
            await openChannelAt(
              ping.server,
              id,
              ping.thread_root_id,
              ping.message_id,
              'push',
              switching
            )
          return
        }
        await openDmAt(id, ping.thread_root_id, ping.message_id, 'push', switching)
      }),

    uploadFile: (key, file) => {
      if (file && refusesFiles(key)) return
      const max = uploadLimit(get(), limitsOf(get().instance).upload_bytes)
      const mode = file ? startMode(get().settings, file.size, max) : null
      if (file && mode === null) {
        if (policyOf(get())) toast('File attachments are off for your account.')
        return
      }
      if (file && mode === 'server' && file.size > max) {
        fail(new Error(tooLargeText(max)))
        return
      }
      if (file && get().settings.p2p_attachments) warmHash(file)
      const { panel } = get()
      const root = panel?.kind === 'thread' && threadKey(panel.root.id) === key ? panel.root : null
      const scope = (root && messageKey(root.channel_id, root.dm_id)) ?? key
      const pending: PendingUpload | null =
        file && mode ? { file, spoiler: false, mode, scope } : null
      set(s => ({ pending: keyed(s.pending, key, pending) }))
    },

    setUploadAlt: (key, alt) =>
      set(s => {
        const cur = s.pending[key]
        return cur ? { pending: { ...s.pending, [key]: { ...cur, alt } } } : {}
      }),

    toggleSpoiler: key =>
      set(s => {
        const cur = s.pending[key]
        return cur ? { pending: { ...s.pending, [key]: { ...cur, spoiler: !cur.spoiler } } } : {}
      }),

    toggleUploadMode: key =>
      set(s => {
        const cur = s.pending[key]
        if (!cur) return {}
        const mode: UploadMode = cur.mode === 'server' ? 'p2p' : 'server'
        if (!attachModes(s.settings).includes(mode)) return {}
        if (mode === 'server' && cur.file.size > uploadLimit(s, limitsOf(s.instance).upload_bytes))
          return {}
        if (mode === 'p2p') warmHash(cur.file)
        return { pending: { ...s.pending, [key]: { ...cur, mode } } }
      }),

    loadOlderThread: () =>
      act(async () => {
        const { panel } = get()
        if (panel?.kind === 'thread') await loadOlderFor(threadKey(panel.root.id))
      }),

    loadNewerThread: () =>
      act(async () => {
        const { panel } = get()
        if (panel?.kind === 'thread') await loadNewerFor(threadKey(panel.root.id))
      }),

    sendThreadMessage: (content, p2pExpiresIn, p2pRelay, cards = [], noPreviews = false) => {
      const { panel, me } = get()
      if (panel?.kind !== 'thread' || !me) return
      const rootId = panel.root.id
      const key = threadKey(rootId)
      if (slowBlocked(key)) return
      const held = textOnlyDestination(get(), key) ? null : (get().pending[key] ?? null)
      const pending = held && p2pRelay !== undefined ? { ...held, relay: p2pRelay } : held
      if (!content.trim() && !pending && !cards.length) return
      const reply = get().replying[key] ?? null
      set(s => ({ pending: keyed(s.pending, key, null), replying: keyed(s.replying, key, null) }))
      if (detached(key)) void get().jumpToPresent(key)
      queueMessage(
        { kind: 'thread', root: rootId, channelId: panel.root.channel_id },
        me,
        content,
        pending,
        p2pExpiresIn ?? null,
        reply,
        cards,
        undefined,
        undefined,
        noPreviews
      )
    },

    searchRun: (args, reset) =>
      act(async () => {
        const s = get()
        if (!hostedViewSwitches(s).part('message_search')) {
          stopSearch()
          set({ search: emptySearch() })
          return
        }
        if (args.channelId !== null) {
          const name = s.view?.kind === 'channel' ? s.view.server : null
          const target = name && instanceTarget(s, name, args.channelId)
          if (
            !target ||
            !canView(target) ||
            !hostedSwitches(s, name, args.channelId).part('message_search')
          ) {
            stopSearch()
            set({ search: emptySearch() })
            return
          }
        }
        const cur = get().search
        if (!reset && (cur.loading || !cur.hasMore || !sameSearch(args, searchFor))) return
        if (reset) {
          epochs.search = (epochs.search ?? 0) + 1
          searchFor = args
        }
        const epoch = epochs.search ?? 0
        const at = sessionMark()
        const current = () => (epochs.search ?? 0) === epoch && at === sessionMark()
        searching?.abort()
        const request = new AbortController()
        searching = request
        let results = reset ? [] : cur.results
        let cursor = reset ? null : (cur.cursor ?? null)
        set({ search: { results, hasMore: true, loading: true, cursor } })
        const { guest, guestServers } = get()
        const start = results.length
        const ask = async (params: SearchParams) => {
          try {
            return await api.search(params, request.signal)
          } catch (e) {
            const wait = searchRetryAfter(e)
            if (wait === null || !current()) throw e
            await sleep(acct.time, wait * 1000)
            if (!current()) throw e
            return api.search(params, request.signal)
          }
        }
        for (let tries = 0; ; tries += 1) {
          let page: Page<SearchResult>
          try {
            page = await ask(searchParams(args, cursor, guest ? guestServers : null))
          } catch (e) {
            if (current())
              set({ search: { results, hasMore: true, loading: false, cursor, failed: e } })
            return
          }
          if (!current()) return
          const state = get()
          if (!hostedViewSwitches(state).part('message_search')) {
            set({ search: emptySearch() })
            return
          }
          const open = (r: SearchResult) =>
            hostedSwitches(state, r.server, r.message.channel_id).part('message_search') !== null
          const next = addSearchPage(results.filter(open), page.items.filter(open), page.next)
          results = next.results
          cursor = page.next
          const done =
            !next.hasMore ||
            results.length - start >= SEARCH_PAGE ||
            tries + 1 >= searchTries(args.q)
          set({ search: { ...next, loading: !done, cursor } })
          if (done) return
        }
      }),

    deleteMessage: id =>
      act(async () => {
        await live(api.call(ops.delete_message, { path: { id } }))
        unhost(id)
        setPinned(id, null)
        const drop = (list: Message[]) => {
          const i = indexOfId(list, id)
          return unlinkPin(i === -1 ? list : [...list.slice(0, i), ...list.slice(i + 1)], id)
        }
        mapTails(drop)
        set(s => ({
          messages: mapLists(s.messages, drop),
          ...(s.editing?.id === id ? { editing: null } : {}),
        }))
      }),

    deleteMedia: messageId =>
      act(async () => {
        await live(api.call(ops.delete_media, { path: { id: messageId } }))
        unhost(messageId)
        patchMessage(messageId, m =>
          m.media ? { ...m, media: { ...m.media, removed: true, removed_by_author: true } } : m
        )
      }),

    deleteEmbed: (messageId, ord, banner) =>
      act(async () => {
        await live(
          api.call(ops.delete_embed, {
            path: { id: messageId, ord },
            query: { banner: banner ? 1 : undefined },
          })
        )
        patchMessage(messageId, m => ({ ...m, embeds: withoutEmbed(m.embeds, ord, banner) }))
      }),

    toggleReaction: (m, emoji, note = true, checked = false) => {
      const { me, guest } = get()
      if (!me || guest) return
      const cur = findMessage(m.id) ?? m
      const place = messageKey(cur.channel_id, cur.dm_id)
      if (cur.e2ee) {
        const adding = !sealedViewOf(get(), cur)?.mine[emoji]
        if (adding && draftSwitches(get(), place).part('reactions') === null) return
        if (adding && note) get().noteEmoji(emojiBase(get().emoji, emoji), emoji)
        if (adding)
          hostedReacted(acct, cur, {
            via: 'toggle',
            actor: me.username,
            emoji,
            added: true,
            previous: null,
            count: null,
          })
        return get()
          .e2eeReact(cur, emoji)
          .catch(e => {
            if (checked) throw e
            fail(e)
          })
      }
      const adding = !reacted(cur, emoji)
      if (
        adding &&
        (!canAddEmoji(cur, emoji) || draftSwitches(get(), place).part('reactions') === null)
      )
        return
      const key = reactorKey(m.id, emoji)
      const apply = (added: boolean) => {
        forgetReactors(key)
        patchReactions(m.id, x =>
          withReaction(x, emoji, added, true, Math.floor(acct.time.now() / 1000))
        )
      }
      apply(adding)
      if (adding && note) get().noteEmoji(emojiBase(get().emoji, emoji), emoji)
      if (adding) {
        const previous = reactionCount(cur, emoji)
        hostedReacted(acct, cur, {
          via: 'toggle',
          actor: me.username,
          emoji,
          added: true,
          previous,
          count: previous + 1,
        })
      }
      const queue = reactionQueue
      const prev = queue.get(key) ?? Promise.resolve()
      let failure: unknown
      const next = prev.then(async () => {
        if (queue !== reactionQueue) return
        try {
          if (adding) await api.call(ops.add_reaction, { path: { id: m.id, emoji } })
          else await api.call(ops.remove_reaction, { path: { id: m.id, emoji } })
        } catch (e) {
          if (queue !== reactionQueue) return
          apply(!adding)
          if (checked) failure = e
          else fail(e)
        }
      })
      queue.set(key, next)
      return next.then(() => {
        if (queue.get(key) === next) queue.delete(key)
        if (failure !== undefined) throw failure
      })
    },

    loadReactors: (messageId, emoji) => {
      const sealed = findMessage(messageId)
      if (sealed?.e2ee) {
        const who = sealedViewOf(get(), sealed)?.reactors[emoji] ?? []
        return Promise.resolve(who.map(u => userRefFor(get(), u)))
      }
      const key = reactorKey(messageId, emoji)
      const known = reactorCache.get(key)
      if (known) return known
      const req = api
        .call(ops.list_reactors, { path: { id: messageId, emoji }, query: { limit: 100 } })
        .catch(e => {
          if (reactorCache.get(key) === req) reactorCache.delete(key)
          throw e
        })
      reactorCache.set(key, req)
      if (reactorCache.size > REACTOR_CACHE) {
        const oldest = reactorCache.keys().next().value
        if (oldest !== undefined) reactorCache.delete(oldest)
      }
      return req
    },
  }

  const handlers = {
    message: ev => {
      if (!remember(ev.message)) return sweepExpired()
      const m = withQuote(ev.message)
      readSlowMessages(acct, [m], offsetOf(clock))
      const rootId = m.thread_root_id
      if (rootId !== null) {
        const tkey = threadKey(rootId)
        const ckey = messageKey(m.channel_id, m.dm_id)
        const bump = (list: Message[]) =>
          patchById(list, rootId, r => ({ ...r, reply_count: r.reply_count + 1 }))
        const held = ckey ? tails.get(ckey) : undefined
        if (ckey && held) tails.set(ckey, bump(held))
        const live = liveKey(tkey)
        const wait = live && (holding(tkey) || waitsForSend(tkey, m))
        if (wait) holdTail(tkey, m)
        const thread = live && !wait ? (appendLive(tkey, [m]) ?? holdLive(tkey, [m])) : {}
        set(s => {
          const messages = { ...s.messages, ...thread.messages }
          if (ckey && messages[ckey]) messages[ckey] = bump(messages[ckey])
          return {
            ...thread,
            messages,
            panel:
              s.panel?.kind === 'thread' && s.panel.root.id === rootId
                ? {
                    ...s.panel,
                    root: { ...s.panel.root, reply_count: s.panel.root.reply_count + 1 },
                  }
                : s.panel,
          }
        })
      } else {
        const key = messageKey(ev.channel_id, ev.dm_id)
        if (key && liveKey(key)) {
          if (holding(key) || waitsForSend(key, m)) holdTail(key, m)
          else set(appendLive(key, [m]) ?? holdLive(key, [m]))
        }
      }
      askP2p([m])
      readQuote(m)
      hostedDelivered(acct, m, 'message')
      const typedIn = rootId !== null ? threadKey(rootId) : messageKey(ev.channel_id, ev.dm_id)
      if (typedIn) noteTyper(typedIn, m.author.username, '', false)
      if (ev.dm_id !== null && get().me) bumpDm(ev.dm_id, m)
      if (m.kind === 'call') return
      if (rootId === null) {
        const scope = messageKey(m.channel_id, m.dm_id)
        if (scope) {
          const meNow = get().me
          const mine = meNow?.username === m.author.username
          const watched = watching(scope)
          set(s => {
            const prev = s.reads[scope] ?? {
              lastRead: mine ? m.id : readsHub.more() ? 0 : m.id - 1,
              latest: 0,
            }
            const mark =
              mine && !watched
                ? ownRead(s.reads[scope], m.id)
                : { ...prev, latest: Math.max(prev.latest, m.id) }
            return { reads: { ...s.reads, [scope]: { ...mark, server: ev.server ?? prev.server } } }
          })
          if (watched) get().markRead(scope, m.id)
        }
      }
      if (ev.server && m.channel_id)
        acct.inbox.follows.message(ev.server, m.channel_id, rootId, m.author.username)
      if (rootId === null && ev.server !== null && groupAlert(m, ev.server)) return
      const me = get().me
      const view = shownView(acct, get().view)
      if (!me || m.author.username === me.username) return
      if (get().blocked[m.author.username]) return
      const scope = messageKey(m.channel_id, m.dm_id)
      const target = scope ? scopeOfKey(scope, ev.server ?? null) : null
      if (!scope || !target) return
      const toMe =
        repliesToMe(m, me.username) || (m.reply_to?.partial === true && m.reply_to.mention)
      if (!m.forward && (mentionsUser(m.content, me.username) || toMe)) return
      const shownIn = rootId !== null ? threadKey(rootId) : scope
      const panel = get().panel
      const open =
        rootId !== null
          ? panel?.kind === 'thread' && panel.root.id === rootId
          : view !== null && viewKey(view) === scope
      const watched =
        open && get().atBottom[shownIn] === true && !detached(shownIn) && inForeground()
      const level =
        ev.server && rootId !== null ? acct.inbox.follows.level(ev.server, rootId) : undefined
      const follows =
        rootId === null
          ? undefined
          : level === undefined
            ? followsThread(get().notifyPrefs, threadKey(rootId), m.dm_id !== null)
            : level === 'all'
      if (
        !messageAlert(scopeRule(get(), target), watched, follows) ||
        !allowsAlert(get().notifyPrefs, m.dm_id !== null ? 'dms' : null, acct.time.now())
      )
        return
      const { dm_id, channel_id } = ev
      const host = ev.server !== null ? get().servers[ev.server] : undefined
      const channel =
        channel_id !== null ? (host?.channels.find(c => c.id === channel_id)?.name ?? null) : null
      const source = m.forward ? quoteSource(get(), m, ev.server ?? undefined) : undefined
      const closedCopy =
        !!m.forward &&
        sourceAccess(
          get(),
          source,
          source?.kind === 'channel' && source.id === m.forward.origin_channel_id
            ? m.forward.origin_sensitive === true
            : undefined,
          acct
        ) !== 'open'
      const file =
        !closedCopy && m.kind !== 'pin' && !isSystem(m) && !m.content && !m.media?.spoiler
      const actor = shownActor(get, dm_id === null ? ev.server : null, m.author)
      const alert = (body: string) => ({
        key: scope,
        receipt: {
          scope: target,
          kind: dm_id !== null ? ('dms' as const) : null,
          read: { key: shownIn, message: m.id },
        },
        actor,
        action: '',
        body: m.expires_at == null ? body : 'Disappearing message',
        file: m.expires_at == null && file && !!m.media?.filename,
        server: dm_id === null ? (host?.display_name ?? null) : null,
        channel,
        dm: dm_id !== null,
        message: true,
        name: nameWithUsername(actor),
        generic: 'New message',
        go: () => {
          if (dm_id !== null) return openDmAt(dm_id, rootId, m.id)
          else if (ev.server !== null && channel_id !== null)
            return openChannelAt(ev.server, channel_id, rootId, m.id)
        },
      })
      const body =
        m.kind === 'pin'
          ? 'Pinned a message'
          : isSystem(m)
            ? systemText(m)
            : closedCopy
              ? 'Forwarded message'
              : m.content || (m.media?.spoiler ? '' : m.media?.filename) || 'Attachment'
      if (m.expires_at == null && m.e2ee && get().e2ee.prefs.notifyText)
        void get()
          .e2eeNotifyBody(m)
          .then(text => alertUser(alert(text ?? body)))
      else alertUser(alert(body))
    },
    message_updated: ev => {
      const id = ev.message ? ev.message.id : ev.id
      dropLinkCards(id)
      if (ev.message) applyUpdated(ev.message)
      else rereadEdited(ev)
      refreshPins(id)
    },
    follows_changed: ev => {
      set(st => {
        const s = st.servers[ev.server]
        if (!s) return {}
        return {
          servers: {
            ...st.servers,
            [ev.server]: {
              ...s,
              channels: s.channels.map(c =>
                c.id === ev.channel_id ? { ...c, follows: ev.counts } : c
              ),
            },
          },
        }
      })
    },
    followers_changed: ev => {
      set(st => {
        const s = st.servers[ev.server]
        if (!s) return {}
        return {
          servers: {
            ...st.servers,
            [ev.server]: {
              ...s,
              channels: s.channels.map(c =>
                c.id === ev.channel_id ? { ...c, followers: ev.count } : c
              ),
            },
          },
        }
      })
    },
    message_published: ev => {
      patchMessage(ev.id, m => ({ ...m, published_at: ev.published_at }))
    },
    message_unpublished: ev => {
      patchMessage(ev.id, m => ({ ...m, published_at: undefined }))
    },
    message_pinned: ev => {
      setPinned(ev.message_id, ev.pinned_at)
      const key = messageKey(ev.channel_id, ev.dm_id)
      if (key && get().pins?.key === key) loadPins(key)
    },
    message_unpinned: ev => {
      setPinned(ev.message_id, null)
    },
    reaction_added: onReaction,
    reaction_removed: onReaction,
    message_deleted: ev => {
      dropDeleted(ev.id, ev.thread_root_id, ev.server)
    },
    messages_deleted: ev => {
      for (const id of ev.ids) dropDeleted(id, ev.thread_root_id, ev.server)
    },
    media_removed: ev => {
      unhost(ev.message_id)
      patchMessage(ev.message_id, m =>
        m.media
          ? {
              ...m,
              media: { ...m.media, removed: true, removed_by_author: ev.removed_by_author },
            }
          : m
      )
    },
    embeds_resolved: ev => {
      if (findMessage(ev.message_id)?.embeds_hidden) return
      rememberEmbeds(ev.message_id, ev.embeds)
      patchMessage(ev.message_id, m => ({ ...m, embeds: ev.embeds }))
    },
    embeds_removed: ev => {
      const cur = pendingEmbeds.get(ev.message_id)
      if (cur) rememberEmbeds(ev.message_id, withoutEmbed(cur, ev.ord, ev.banner))
      patchMessage(ev.message_id, m => ({
        ...m,
        embeds: withoutEmbed(m.embeds, ev.ord, ev.banner),
      }))
    },
    dm_created: ev => {
      const { me } = get()
      if (me && ev.dm_users.includes(me.username)) bumpDm(ev.dm_id)
    },
    dm_updated: ev => {
      set(s => ({ dms: s.dms.map(d => (d.id === ev.dm_id ? { ...d, seal: ev.seal } : d)) }))
      const closed = closedDms.get(ev.dm_id)
      if (closed) closedDms.set(ev.dm_id, { ...closed, seal: ev.seal })
    },
    dm_closed: ev => {
      if (get().me?.username === ev.username) hideDm(ev.dm_id)
    },
    dm_reopened: ev => {
      if (get().me?.username !== ev.username) return
      closedDms.delete(ev.dm_id)
      bumpDm(ev.dm_id)
    },
    user_blocked: ev => {
      if (get().me?.username === ev.username) noteBlocked(ev.blocked)
    },
    user_unblocked: ev => {
      if (get().me?.username === ev.username) noteUnblocked(ev.blocked)
    },
    p2p_availability: ev => {
      const { hoster, ids, online } = ev
      set(s => ({
        p2pAvailability: { ...s.p2pAvailability, [hoster]: { ids, online } },
      }))
    },
    p2p_peer: ev => {
      p2p.granted(ev)
    },
    p2p_hosted: ev => {
      if (typeof ev.key === 'string' && typeof ev.peer_id === 'string')
        p2p.setServeKey(ev.key, ev.peer_id, ev.now ?? null)
      void p2p.reconcile(ev.live, ev.checked)
    },
  } satisfies Handlers

  return {
    historyRows,
    handlers,
    actions,
    askP2p,
    closedDms,
    detached,
    dmPager,
    dropDeleted,
    dropEditIn,
    dropLinkCards,
    fetchPage,
    findMessage,
    firstPage,
    forgetPending,
    forgetViews,
    trimWindows,
    followMessages,
    headLoad,
    historyGen,
    liveKey,
    loadAround,
    loadPins,
    loadingHead,
    mapTails,
    newHistory,
    openMessageAt,
    patchReactions,
    reauthorLinkCards,
    reopenDm,
    tails,
    views,
    mapLists,
    bumpDmGen: () => {
      dmGen += 1
    },
    forget,
  }
}
