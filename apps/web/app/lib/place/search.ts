import { hostedSwitches, offHere, roomSwitches } from './features'
import type { AccountSession } from '../client/session'
import type { P2pApp } from '../p2p/app/runtime'
import type { MemberView } from '../p2p/server'
import { ownsP2pServer } from '../p2p/server/types'
import { shortSearch, type SearchArgs } from '../search'
import type { Message, SearchResult, UserRef } from '../types'
import type { ViewingTarget } from '../viewing'
import { defineFeature } from './feature'
import { fromLive, type Load, type LoadMaker } from '../load'
import { time } from '../platform/time'
import { built, type Live } from './live'
import { create } from 'zustand'
import { INDEX_OFF, SEALED_NOTE, SEARCH_OFF, dmHits, sealedDm } from '../e2ee/search'
import type { IndexDoc } from '../palette_index'
import { limitsFor } from '../p2p/user_limits'
import type { RChatState } from '../store_types'
import type { Narrowing } from '../search_query'

// The filters as typed; `channel` is a channel id ('' for any).
export interface SearchFilters {
  q: string
  from: string
  channel: string
  hasFile: boolean
  beforeTs: number | null
  afterTs: number | null
  // The operators past these (search_query.ts).
  narrow?: Narrowing
}

// A result of the search panel, whichever side found it: where it is, who wrote it and what.
export interface SearchHit {
  key: string
  channel: string
  server: string
  // The channel and server names are your own text.
  ownPlace: boolean
  // An account opens its profile card in `server`; a key shows the picture and name its room
  // has for it; null for a hit whose room is closed here.
  author:
    | { kind: 'account'; user: UserRef; server: string | null }
    | { kind: 'key'; ik: string; name: string; of: readonly MemberView[] | undefined }
    | null
  createdAt: number
  content: string
  // Your own message: its text and file name are never masked for you.
  own: boolean
  forwarded: boolean
  // The attachment's label, or null without one.
  file: string | null
  fileSpoiler?: boolean
  // A forwarded instance copy, shown only when its source room is open here.
  copy?: { message: Pick<Message, 'forward' | 'channel_id'>; server: string }
  // A hit from a room closed here: the room to ask about before showing it.
  reveal?: ViewingTarget
  onOpen: () => void
}

export interface SearchState {
  // Why a search opened in this place is unavailable.
  off: string | null
  // The "in:" choices (the place's channels), or none.
  channels: { id: string; name: string }[] | undefined
  hits: SearchHit[]
  loading: boolean
  hasMore: boolean
  // Changes with every page, so the next one loads when the end shows again.
  pageKey: string
  // A query to start with; a new `n` puts its text in the field again.
  seed: { q: string | null; n: number } | null
  // Shown under the filters (where the search looks).
  note: string | null
  // Whether the search is an identity's (over what this device stores) and not an account's.
  byIdentity: boolean
  // What the last page failed with (null: nothing); the page can be asked for again.
  failure: unknown
}

export interface Search {
  state: Live<SearchState>
  // The results as a load: loading until the first page is here, refused when it did not come,
  // empty when nothing matches. A later page that fails leaves the hits with `failure` beside
  // them. Asking again runs the last search afresh.
  results: Live<Load<SearchState>>
  // A first page (`fresh`) or the next one.
  run: (f: SearchFilters, fresh: boolean) => void
  close: () => void
  // Whether, for this text, the next page loads only when asked for or scrolled to, not as soon
  // as the end shows.
  steps: (q: string) => boolean
  // Keeps what the results need loaded; the answer stops it.
  watch: () => () => void
}

// What a search shows for its state: the hits once there are some (a search that found none yet
// and can go on counts, so its way to older messages shows), else that it is loading, refused or
// without a match.
export const searchLoad = (s: SearchState, make: LoadMaker<SearchState>): Load<SearchState> => {
  if (s.hits.length > 0) return make.ready(s)
  if (s.failure !== null) return make.failed(s.failure)
  if (s.loading) return make.loading()
  return s.hasMore ? make.ready(s) : make.empty()
}

// A search with its results as a load. Asking again runs the last filters afresh.
const withResults = (search: Omit<Search, 'results'>): Search => {
  let last: SearchFilters | null = null
  return {
    ...search,
    run: (f, fresh) => {
      if (search.state.get().off) return
      last = f
      search.run(f, fresh)
    },
    results: fromLive(time(), search.state, searchLoad, () => {
      if (last && !search.state.get().off) search.run(last, true)
    }),
  }
}

const hosted = (account: AccountSession, server: string | null): Search => {
  const { store, viewing } = account
  const { useViewing, canView, instanceTarget } = viewing
  const parts = (initial: boolean) => () => {
    const s = initial ? store.getInitialState() : store.getState()
    return [
      s.search,
      server === null ? undefined : s.servers[server]?.channels,
      s.me?.username ?? null,
      s.me?.servers,
      s.servers,
      useViewing.getState().revision,
      s.settings,
      s.view?.kind === 'channel' && s.view.server === server ? s.view.channelId : null,
    ] as const
  }
  const state = (initial: boolean) =>
    built(parts(initial), ([search, channels, me, mine, , , , current]): SearchState => {
      const s = initial ? store.getInitialState() : store.getState()
      const on = (room: string | null, ch: number | null) =>
        hostedSwitches(s, room, ch).part('message_search') !== null
      const owns = (name: string) => me !== null && mine?.find(x => x.name === name)?.creator === me
      const open = (r: SearchResult) => () => void store.getState().openResult(r)
      return {
        off: offHere(hostedSwitches(s, server, current), 'message_search'),
        channels: channels
          ?.filter(c => on(server, c.id))
          .map(c => ({ id: String(c.id), name: c.name })),
        hits: search.results
          .filter(r => on(r.server, r.message.channel_id))
          .map((r): SearchHit => {
            const t = instanceTarget(store.getState(), r.server, r.message.channel_id ?? -1)
            if (!t || !canView(t))
              return {
                key: String(r.message.id),
                channel: r.channel_name,
                server: r.server,
                ownPlace: false,
                author: null,
                createdAt: r.message.created_at,
                content: '',
                own: false,
                forwarded: false,
                file: null,
                ...(t ? { reveal: t } : {}),
                onOpen: open(r),
              }
            return {
              key: String(r.message.id),
              channel: r.channel_name,
              server: r.server,
              ownPlace: owns(r.server),
              author: { kind: 'account', user: r.message.author, server: r.server },
              createdAt: r.message.created_at,
              content: r.message.content,
              own: !r.message.webhook && r.message.author.username === me,
              forwarded: !!r.message.forward,
              file: r.message.media?.filename ?? null,
              fileSpoiler: r.message.media?.spoiler,
              ...(r.message.forward ? { copy: { message: r.message, server: r.server } } : {}),
              onOpen: open(r),
            }
          }),
        loading: search.loading,
        hasMore: search.hasMore,
        pageKey: `${search.results.length}:${search.cursor ?? ''}`,
        seed: { q: search.seed ?? null, n: search.seedN ?? 0 },
        note: null,
        byIdentity: false,
        failure: search.failed ?? null,
      }
    })
  return withResults({
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const stops = [store.subscribe(changed), useViewing.subscribe(changed)]
        return () => stops.forEach(stop => stop())
      },
    },
    run: (f, fresh) =>
      void store.getState().searchRun(
        {
          q: f.q,
          from: f.from,
          channelId: f.channel ? Number(f.channel) : null,
          hasFile: f.hasFile,
          beforeTs: f.beforeTs,
          afterTs: f.afterTs,
          narrow: f.narrow,
        } satisfies SearchArgs,
        fresh
      ),
    close: () => store.getState().closePanel(),
    steps: shortSearch,
    // The servers of the results are looked up, so their channels can be opened and asked about.
    watch: () => {
      let seen: unknown = null
      let asked = new Set<string>()
      const run = () => {
        const s = store.getState()
        if (s.search.results !== seen) {
          seen = s.search.results
          asked = new Set()
        }
        if (offHere(hostedSwitches(s, server), 'message_search')) return
        for (const r of s.search.results) {
          if (s.servers[r.server] || asked.has(r.server)) continue
          asked.add(r.server)
          void s.discoverChannels(r.server).catch(() => {})
        }
      }
      run()
      return store.subscribe(run)
    },
  })
}

// Who wrote a message of DM `dmId`: the other person, or yourself.
const dmAuthor = (s: RChatState, dmId: number, username: string): UserRef | null => {
  const dm = s.dms.find(d => d.id === dmId)
  if (dm?.other.username === username) return dm.other
  return s.me?.username === username ? s.me : null
}

const dmMessage = (s: RChatState, dmId: number, id: number) => {
  for (const list of Object.values(s.messages)) {
    const m = list.find(m => m.id === id && m.dm_id === dmId)
    if (m) return m
  }
  return undefined
}

// An encrypted DM's search: what this device's index holds of it, never the server.
const sealed = (account: AccountSession, dmId: number): Omit<Search, 'results'> => {
  const { store, indexer } = account
  const found = create<{ docs: readonly IndexDoc[]; n: number }>(() => ({ docs: [], n: 0 }))
  const parts = (initial: boolean) => () => {
    const s = initial ? store.getInitialState() : store.getState()
    return [
      found.getState(),
      s.e2ee.prefs.search,
      indexer.useIndexStatus.getState().mode,
      s.dms,
      s.me,
    ] as const
  }
  const state = (initial: boolean) =>
    built(parts(initial), ([res, on, mode]): SearchState => {
      const s = initial ? store.getInitialState() : store.getState()
      return {
        off: !on ? SEARCH_OFF : mode === 'off' ? INDEX_OFF : null,
        channels: undefined,
        hits: res.docs.map((d): SearchHit => {
          const user = dmAuthor(s, dmId, d.author)
          return {
            key: d.id,
            channel: '',
            server: '',
            ownPlace: false,
            author: user && { kind: 'account', user, server: null },
            createdAt: d.at,
            content: d.text,
            own: d.author === s.me?.username,
            forwarded: false,
            file: null,
            onOpen: () => {
              if (d.msg !== null) void store.getState().openMessage(d.msg)
            },
          }
        }),
        loading: false,
        hasMore: false,
        pageKey: `${res.n}:${res.docs.length}`,
        seed: null,
        note: SEALED_NOTE,
        byIdentity: false,
        failure: null,
      }
    })
  return {
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const stops = [
          store.subscribe(changed),
          found.subscribe(changed),
          indexer.useIndexStatus.subscribe(changed),
        ]
        return () => stops.forEach(stop => stop())
      },
    },
    run: f => {
      const s = store.getState()
      const ix = indexer.paletteIndex()
      const docs = ix
        ? dmHits(
            ix.where(d => d.dm === dmId && indexer.docVisible(s, d)),
            dmId,
            f,
            id => dmMessage(s, dmId, id),
            limitsFor(s.me?.username ?? '', account.conn).search
          )
        : []
      found.setState(r => ({ docs, n: r.n + 1 }))
    },
    close: () => store.getState().closePanel(),
    steps: () => false,
    watch: () => () => {},
  }
}

// A hosted DM searches the instance, or only this device once it has had encrypted messages.
const hostedDm = (account: AccountSession, dmId: number): Search => {
  const server = hosted(account, null)
  const local = sealed(account, dmId)
  const side = (initial = false) => {
    const { store } = account
    return sealedDm(initial ? store.getInitialState() : store.getState(), dmId) ? local : server
  }
  return withResults({
    state: {
      get: () => side().state.get(),
      initial: () => (side(true).state.initial ?? side(true).state.get)(),
      subscribe: changed => {
        const stops = [server.state.subscribe(changed), local.state.subscribe(changed)]
        return () => stops.forEach(stop => stop())
      },
    },
    run: (f, fresh) => side().run(f, fresh),
    close: () => side().close(),
    steps: q => side().steps(q),
    watch: () => side().watch(),
  })
}

const peer = (app: P2pApp, room: string | null): Search => {
  const { useP2p, memberName, p2pSearch } = app
  const parts = (initial: boolean) => () => {
    const s = initial ? useP2p.getInitialState() : useP2p.getState()
    const account = initial ? app.owner.store.getInitialState() : app.owner.store.getState()
    return [
      s.search,
      s.servers,
      s.me,
      account.settings,
      s.server?.room === room ? s.server.ch : null,
    ] as const
  }
  const state = (initial: boolean) =>
    built(parts(initial), ([search, servers, me, settings, current]): SearchState => ({
      off: offHere(
        roomSwitches(room === null ? null : servers[room], settings, current),
        'message_search'
      ),
      channels:
        room === null
          ? undefined
          : servers[room]?.channels.filter(
              c =>
                c.kind === 'text' &&
                roomSwitches(servers[room], settings, c.id).part('message_search')
            ),
      hits: search.hits
        .filter(h => roomSwitches(servers[h.room], settings, h.ch).part('message_search'))
        .map((h): SearchHit => {
          const v = servers[h.room]
          const att = h.m.fwd?.att ?? h.m.att
          return {
            key: h.m.id,
            channel: v?.channels.find(c => c.id === h.ch)?.name ?? '',
            server: v?.name ?? 'P2P server',
            ownPlace: ownsP2pServer(v, me),
            author: {
              kind: 'key',
              ik: h.m.sender,
              name: memberName(h.room, h.m.sender),
              of: v?.members,
            },
            createdAt: Math.floor(h.m.ts / 1000),
            content: h.m.fwd ? h.m.fwd.body : h.m.body,
            own: h.m.sender === me,
            forwarded: !!h.m.fwd,
            file: att[0]?.name ?? null,
            fileSpoiler: att[0]?.spoiler,
            onOpen: () => void p2pSearch.openHit(h),
          }
        }),
      loading: search.loading,
      hasMore: search.next !== null,
      pageKey: `${search.hits.length}:${search.next ?? ''}`,
      seed: null,
      note: search.indexing
        ? 'Searches messages stored on this device. Still indexing, so some may be missing.'
        : 'Searches messages stored on this device',
      byIdentity: true,
      failure: search.failed ?? null,
    }))
  return withResults({
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        const stops = [useP2p.subscribe(changed), app.owner.store.subscribe(changed)]
        return () => stops.forEach(stop => stop())
      },
    },
    run: (f, fresh) =>
      void p2pSearch.run(
        {
          q: f.q,
          from: f.from,
          ch: f.channel || null,
          hasFile: f.hasFile,
          beforeTs: f.beforeTs,
          afterTs: f.afterTs,
          narrow: f.narrow,
        },
        fresh
      ),
    close: () => p2pSearch.close(),
    steps: () => false,
    watch: () => () => {},
  })
}

// Search from a place: an account searches its instance, an identity what its device stores.
export const search = defineFeature<Search>('search', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: place => hostedDm(place.account, place.dmId),
  p2pDm: place => peer(place.app, null),
})

const own = new WeakMap<AccountSession, Search>()

// The account's search of its instance, for a panel open outside any place.
export const accountSearch = (account: AccountSession): Search => {
  let known = own.get(account)
  if (!known) {
    known = hosted(account, null)
    own.set(account, known)
  }
  return known
}
