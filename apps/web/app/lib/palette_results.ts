// What the palette lists for the typed text: places to go, people, commands, messages from the
// local index, API operations and help, ranked and grouped. Pure apart from the actions the
// items run, so it is tested without a DOM.

import { hostedViewSwitches } from './place/features'
import { APP_ACTION_INFO, APP_ACTIONS } from './keybinds'
import { micGate } from './mic_gate'
import { bindLabel } from './voice_input'
import { channelTarget } from './viewing'
import {
  Bot,
  CircleHelp,
  Command,
  Folder,
  Hash,
  History,
  Keyboard,
  Megaphone,
  MessageSquare,
  MessageSquareText,
  MessagesSquare,
  Search,
  Server,
  User,
  Volume2,
} from 'lucide-react'
import { apiTail } from './api_version'
import type { Recent } from './home'
import { previewText } from './invite'
import { fillPath, type HistoryEntry, type Operation } from './openapi'
import {
  GROUP_LABELS,
  prefixesFor,
  parseQuery,
  rank,
  type PaletteGroup,
  type PaletteItem,
  type Ranked,
  type UsageMap,
} from './palette'
import { paletteCtx } from './actions/ctx'
import { currentPaletteActor, paletteCommands } from './actions/palette'
import type { IndexDoc, PaletteIndex } from './palette_index'
import { openPalette, setPaletteView } from './palette_store'
import { SHORTCUTS, shortcutLabel } from './shortcuts'
import { client } from './client/client'
import type { AccountSession } from './client/session'
import type { RChatState } from './store_types'
import type { Message, ServerSummary, UserRef } from './types'

export interface ResultCtx {
  usage: UsageMap
  now: number
  index: PaletteIndex | null
  visible: (d: IndexDoc) => boolean
  ops: Operation[] | null
  history: HistoryEntry[]
  recents: Recent[]
  mask: (text: string) => string
}

export interface Section {
  group: PaletteGroup
  label: string
  items: Ranked<PaletteItem>[]
  owner?: { account: AccountSession; local: string | null; label: string }
}

const SNIPPET_MAX = 120

// One line of a message for a result row: spoilers as blocks, the personal filter applied.
export const snippet = (text: string, mask: (t: string) => string) => {
  const line = previewText(mask(text))
  return line.length > SNIPPET_MAX ? `${line.slice(0, SNIPPET_MAX - 1)}…` : line
}

const paletteServers = (s: RChatState) => {
  const joined = new Map<string, ServerSummary | undefined>()
  for (const row of s.me?.servers ?? []) if (!joined.has(row.name)) joined.set(row.name, row)
  for (const name of s.guestServers) if (!joined.has(name)) joined.set(name, undefined)
  return joined
}

const serverLabel = (s: RChatState, name: string, row: ServerSummary | undefined) =>
  row?.display_name ?? s.servers[name]?.display_name ?? s.guestNames[name] ?? name

const channelOf = (s: RChatState, server: string, id: number) =>
  s.servers[server]?.channels.find(c => c.id === id)

// Match the channel list even when a destination came from recents or a peer identity.
export function paletteChannelIcon(channel?: { kind: string; announcement?: boolean }) {
  if (channel?.kind === 'voice') return Volume2
  if (channel?.kind === 'forum') return MessagesSquare
  return channel?.announcement ? Megaphone : Hash
}

export const serverItems = (
  s: RChatState,
  acct = client.shown(),
  joined = paletteServers(s)
): PaletteItem[] => {
  return Array.from(joined, ([name, row]) => ({
    id: `server_${name}`,
    title: serverLabel(s, name, row),
    subtitle: 'Server',
    keywords: [name],
    group: 'navigation',
    icon: Server,
    name: true,
    own: !!s.me && row?.creator === s.me.username,
    run: () => void acct.store.getState().openServer(name),
  }))
}

export const channelItems = (
  s: RChatState,
  acct = client.shown(),
  joined = paletteServers(s)
): PaletteItem[] => {
  const out: PaletteItem[] = []
  for (const [server, d] of Object.entries(s.servers)) {
    const label = serverLabel(s, server, joined.get(server))
    const cats = new Map((d.categories ?? []).map(c => [c.id, c.name]))
    for (const c of d.channels) {
      const cat = c.category_id != null ? cats.get(c.category_id) : undefined
      out.push({
        id: `channel_${c.id}`,
        title: c.name,
        subtitle: cat ? `${label} · ${cat}` : label,
        subtitleName: true,
        keywords: cat ? [cat] : [],
        group: 'navigation',
        icon: paletteChannelIcon(c),
        run: () => void acct.store.getState().openChannel(server, c.id),
      })
    }
    for (const cat of d.categories ?? []) {
      const first = d.channels.find(c => c.category_id === cat.id)
      out.push({
        id: `category_${cat.id}`,
        title: cat.name,
        subtitle: `Category in ${label}`,
        subtitleName: true,
        group: 'navigation',
        icon: Folder,
        run: () => {
          acct.store.getState().setCategoriesCollapsed(server, [cat.id], false)
          if (first) void acct.store.getState().openChannel(server, first.id)
          else void acct.store.getState().openServer(server)
        },
      })
    }
  }
  return out
}

const dmTitle = (s: RChatState, other: UserRef, self: boolean) =>
  self ? `${other.display_name} (you)` : other.display_name

export const dmItems = (s: RChatState, acct = client.shown()): PaletteItem[] =>
  s.dms
    .filter(d => !d.closed)
    .map(d => ({
      id: `dm_${d.id}`,
      title: dmTitle(s, d.other, d.is_self),
      subtitle: `@${d.other.username}`,
      subtitleName: true,
      keywords: [d.other.username],
      group: 'navigation',
      icon: MessageSquare,
      name: true,
      own: d.is_self,
      run: () => void acct.store.getState().openDm(d.id),
    }))

const THREADS_MAX = 40

export const threadItems = (
  s: RChatState,
  mask: (t: string) => string,
  acct = client.shown()
): PaletteItem[] => {
  const roots: { m: Message; server: string }[] = []
  for (const [server, d] of Object.entries(s.servers))
    for (const c of d.channels) {
      if (
        !acct.viewing.canView(
          channelTarget(s.me?.username ?? null, 'instance', server, c, acct.conn)
        )
      )
        continue
      for (const m of s.messages[`c${c.id}`] ?? [])
        if (m.reply_count > 0 && m.kind === 'user' && !Object.hasOwn(s.blocked, m.author.username))
          roots.push({ m, server })
    }
  roots.sort((a, b) => b.m.created_at - a.m.created_at)
  return roots.slice(0, THREADS_MAX).map(({ m, server }) => {
    const ch = m.channel_id !== null ? channelOf(s, server, m.channel_id)?.name : null
    return {
      id: `thread_${m.id}`,
      title: snippet(m.content, mask) || 'Thread',
      subtitle: `Thread${ch ? ` in #${ch}` : ''} · ${m.reply_count} ${m.reply_count === 1 ? 'reply' : 'replies'}`,
      group: 'navigation',
      icon: MessagesSquare,
      run: async () => {
        const at = acct.lifetime.sessionMark()
        if (m.channel_id !== null) await acct.store.getState().openChannel(server, m.channel_id)
        const state = acct.store.getState()
        if (at === acct.lifetime.sessionMark() && !Object.hasOwn(state.blocked, m.author.username))
          await state.openThread(m)
      },
    }
  })
}

export const recentItems = (
  s: RChatState,
  recents: Recent[],
  acct = client.shown()
): PaletteItem[] =>
  recents.flatMap((r): PaletteItem[] => {
    if (r.kind === 'p2p') return []
    const v = s.view
    if (
      v &&
      (v.kind === 'dm'
        ? r.kind === 'dm' && r.dmId === v.dmId
        : r.kind === 'channel' && r.channelId === v.channelId)
    )
      return []
    if (r.kind === 'dm') {
      const d = s.dms.find(x => x.id === r.dmId && !x.closed)
      return d
        ? [
            {
              id: `dm_${d.id}`,
              title: dmTitle(s, d.other, d.is_self),
              subtitle: 'Direct message',
              group: 'recent',
              icon: MessageSquare,
              name: true,
              run: () => void acct.store.getState().openDm(d.id),
            },
          ]
        : []
    }
    const channel = channelOf(s, r.server, r.channelId)
    const name = channel?.name ?? r.channel
    const joined = s.me?.servers.find(x => x.name === r.server)
    if (!name || !joined) return []
    return [
      {
        id: `channel_${r.channelId}`,
        title: name,
        subtitle: s.servers[r.server]
          ? serverLabel(s, r.server, joined)
          : (r.serverName ?? r.server),
        subtitleName: true,
        group: 'recent',
        icon: paletteChannelIcon(channel),
        run: () => void acct.store.getState().openChannel(r.server, r.channelId),
      },
    ]
  })

const personRun = (s: RChatState, u: UserRef, acct = client.shown()) =>
  s.me && !s.guest
    ? () => void acct.store.getState().startDm(u.username)
    : () => acct.store.getState().openProfile(u, null, Math.round(window.innerWidth / 2), 96)

export const peopleItems = (
  s: RChatState,
  ctx: ResultCtx,
  q: string,
  acct = client.shown()
): PaletteItem[] => {
  const seen = new Map<string, UserRef>()
  const note = (u: UserRef) => {
    if (!seen.has(u.username)) seen.set(u.username, u)
  }
  for (const d of s.dms) if (!d.closed && !d.is_self) note(d.other)
  for (const f of s.friends.list) note(f.user)
  for (const f of s.onlineFriends.list) note(f.user)
  for (const r of s.incomingRequests.list) note(r.user)
  for (const list of Object.values(s.members)) for (const m of list.list) note(m)
  for (const info of Object.values(s.memberInfo))
    for (const m of Object.values(info)) if (m) note(m)
  if (ctx.index && q)
    for (const hit of ctx.index.search(q, { kind: 'member', limit: 30, visible: ctx.visible }))
      note({
        username: hit.doc.author,
        display_name: hit.doc.name,
        avatar_kind: 'identicon',
        avatar_color: null,
        avatar_image: null,
      })
  const me = s.me?.username
  return [...seen.values()]
    .filter(u => u.username !== me && !Object.hasOwn(s.blocked, u.username))
    .map(u => ({
      id: `person_${u.username}`,
      title: u.display_name,
      subtitle: `@${u.username}`,
      subtitleName: true,
      keywords: [u.username],
      group: 'people',
      icon: User,
      name: true,
      run: personRun(s, u, acct),
    }))
}

const when = (at: number) => new Date(at * 1000).toLocaleDateString()

export const messageItems = (
  s: RChatState,
  ctx: ResultCtx,
  q: string,
  limit: number,
  acct = client.shown()
): Ranked<PaletteItem>[] => {
  if (!ctx.index || q.length < 2) return []
  return ctx.index
    .search(q, { kind: 'message', limit, visible: ctx.visible })
    .map(({ doc, score }) => {
      const source = acct.indexer.indexSource(doc.source)
      const place = source?.place(doc, s) ?? ''
      const item: PaletteItem = {
        id: `message_${doc.id}`,
        // Streamer mode shows where, never what.
        title: s.streamer ? `Message from ${doc.name}` : snippet(doc.text, ctx.mask) || 'Message',
        subtitle: [s.streamer ? null : doc.name, place, when(doc.at)].filter(Boolean).join(' · '),
        group: 'messages',
        icon: doc.thread !== null ? MessagesSquare : MessageSquareText,
        name: s.streamer,
        subtitleName: true,
        run: () => source?.open(doc),
      }
      return { item, score, hits: [] }
    })
}

export const apiItems = (ops: Operation[]): PaletteItem[] =>
  ops.map(op => ({
    id: `api_${op.id}`,
    title: op.summary,
    subtitle: `${op.method} ${op.path}`,
    aliases: [`${op.method} ${op.path}`, apiTail(op.path) ?? op.path],
    keywords: [op.tag],
    group: 'api',
    icon: Bot,
    hint: op.method,
    keepOpen: true,
    run: () => setPaletteView({ kind: 'api', op: op.id }),
  }))

export const historyItems = (history: HistoryEntry[], ops: Operation[]): PaletteItem[] =>
  history.flatMap((h, i): PaletteItem[] => {
    const op = ops.find(o => o.id === h.op)
    return op
      ? [
          {
            id: `apihistory_${i}`,
            // From the template and the saved (redacted) values: secrets stay `{name}`.
            title: `${op.method} ${fillPath(op, h.values)}`,
            subtitle: `${h.status || 'No answer'} · ${op.summary}`,
            group: 'recent',
            icon: History,
            hint: h.method,
            keepOpen: true,
            run: () => setPaletteView({ kind: 'api', op: op.id, values: h.values }),
          },
        ]
      : []
  })

export const helpItems = (guest = false, acct = client.shown()): PaletteItem[] => [
  ...(!guest
    ? [
        {
          id: 'help_command_log',
          title: 'Command log',
          subtitle: 'Review commands and private replies on this device',
          group: 'help' as const,
          icon: History,
          run: () => acct.store.getState().openDialog({ kind: 'settings', section: 'command_log' }),
        },
      ]
    : []),
  ...prefixesFor(guest).map(p => ({
    id: `help_${p.mode}`,
    title: `${p.prefix}  ${p.label}`,
    subtitle:
      p.mode === 'channels'
        ? 'Channels, categories, threads and servers'
        : p.mode === 'people'
          ? 'Friends, DMs and members'
          : p.mode === 'commands'
            ? 'Every action, settings included'
            : p.mode === 'api'
              ? 'Send requests to the API as yourself'
              : 'This list',
    group: 'help' as const,
    icon: p.mode === 'help' ? CircleHelp : Command,
    keepOpen: true,
    run: () => openPalette(p.prefix, acct),
  })),
  ...APP_ACTIONS.flatMap(a => {
    const first = micGate.settings().binds[a][0]
    return first
      ? [
          {
            id: `help_key_${a}`,
            title: APP_ACTION_INFO[a].label,
            subtitle: 'Shortcut',
            hint: bindLabel(first),
            group: 'help' as const,
            icon: Keyboard,
            run: () => acct.store.getState().openDialog({ kind: 'settings', focus: 'shortcuts' }),
          },
        ]
      : []
  }),
  ...SHORTCUTS.filter(sc => sc.where === 'anywhere').map(sc => ({
    id: `help_key_${sc.keys}`,
    title: sc.action,
    subtitle: 'Shortcut',
    hint: shortcutLabel(sc.keys),
    group: 'help' as const,
    icon: Keyboard,
    run: () => acct.store.getState().openDialog({ kind: 'settings', focus: 'shortcuts' }),
  })),
]

const take = (
  out: Section[],
  group: PaletteGroup,
  items: Ranked<PaletteItem>[],
  max: number,
  label = GROUP_LABELS[group]
) => {
  if (items.length) out.push({ group, label, items: items.slice(0, max) })
}

const searchServerItem = (
  s: RChatState,
  q: string,
  acct = client.shown()
): Ranked<PaletteItem>[] =>
  s.view?.kind === 'channel' && q && hostedViewSwitches(s).part('message_search')
    ? [
        {
          item: {
            id: 'search_server',
            title: `Search the server for “${q}”`,
            group: 'messages',
            icon: Search,
            run: () => acct.store.getState().openSearch(q),
          },
          score: 0,
          hits: [],
        },
      ]
    : []

// Help and API picks can outlive their original actor too. Bind only the
// displayed results, after ranking and limiting the operations list.
function bindActor(sections: Section[], acct: AccountSession, s: RChatState) {
  const current = currentPaletteActor(acct, s)
  for (const section of sections) {
    for (const { item } of section.items) {
      if (item.action) continue // Slash commands already check the action and actor.
      const run = item.run
      item.available = current
      item.run = () => (current() ? run() : undefined)
    }
  }
  return sections
}

export const noApi = (s: Pick<RChatState, 'guest' | 'me' | 'signedOut' | 'authExpired'>) =>
  s.guest || !s.me || s.signedOut || s.authExpired

// Prefer common destinations to whichever actions happened to register
// first. Only suggest commands that survived the registry's account gates.
const suggestions = [
  'letters',
  'new_letter',
  'feed',
  'feed_write',
  'start_dm',
  'settings_settings',
  'switch_account',
  'browse_servers',
  'inbox',
  'home',
]

export const buildSections = (
  s: RChatState,
  text: string,
  ctx: ResultCtx,
  acct = client.shown(),
  contentOnly = false,
  commandState = s
): Section[] => {
  const { mode, q } = parseQuery(text)
  const { usage, now } = ctx
  const out: Section[] = []
  const r = <T extends PaletteItem>(items: T[], query = q) => rank(items, query, usage, now)
  const navigation = () => {
    const joined = paletteServers(s)
    const servers = serverItems(s, acct, joined)
    const channels = channelItems(s, acct, joined)
    const threads = threadItems(s, ctx.mask, acct)
    return mode === 'channels'
      ? [...channels, ...threads, ...servers]
      : [...servers, ...channels, ...dmItems(s, acct), ...threads]
  }

  // A narrowed lookup never needs command expansion or argument choices.
  if (mode === 'channels') {
    take(out, 'navigation', r(navigation()), 50)
    return out
  }
  if (mode === 'people') {
    take(out, 'people', r(peopleItems(s, ctx, q, acct)), 50)
    return out
  }
  if (contentOnly && mode !== 'all') return out
  if (mode === 'help') {
    take(out, 'help', r(helpItems(noApi(s), acct)), 50)
    return bindActor(out, acct, s)
  }
  const commands = contentOnly ? [] : paletteCommands(paletteCtx(commandState, acct))
  const selection = commands.filter(c => c.group === 'selection')
  const others = commands.filter(c => c.group !== 'selection')
  if (mode === 'api') {
    const first = q.split(/\s/, 1)[0].toLowerCase()
    const slash = others
      .filter(c => c.slash?.startsWith(first))
      .map(c => ({ ...c, title: `/${c.slash}  ${c.title}` }))
    take(out, 'commands', r(slash, ''), 5)
    if (noApi(s) || !ctx.ops) return out
    if (!q) take(out, 'recent', r(historyItems(ctx.history, ctx.ops), ''), 8, 'Recent requests')
    take(out, 'api', r(apiItems(ctx.ops)), q ? 40 : 200)
    return bindActor(out, acct, s)
  }
  // In both the combined list and > mode, keep selection and complete
  // commands ahead of suggestions. Enter must honor the same argument check.
  take(out, 'selection', r(selection), 20)
  const parsed = new Set<string>()
  if (q) {
    const run = others.flatMap(c => {
      const arg = c.parse?.(q)
      if (!arg || c.disabled || c.arg?.check?.(arg)) return []
      parsed.add(c.id)
      return [{ ...c, title: `${c.title}: ${arg}`, arg: undefined, run: () => c.run(arg) }]
    })
    take(
      out,
      'commands',
      run.map(item => ({ item, score: 0, hits: [] })),
      3,
      'Run'
    )
  }
  const ranked = r(parsed.size ? others.filter(item => !parsed.has(item.id)) : others)
  if (mode === 'commands') {
    take(out, 'commands', ranked, 100)
    return out
  }
  if (!q) {
    take(out, 'recent', r(recentItems(s, ctx.recents, acct), ''), 5)
    const used = ranked.filter(x => Object.hasOwn(usage, x.item.id))
    const frequent = used.slice(0, 6)
    take(out, 'commands', frequent, 6, 'Frequent commands')
    const remaining = new Map(
      ranked
        .filter(x => !x.item.disabled && !x.item.danger && !frequent.includes(x))
        .map(x => [x.item.id, x])
    )
    const picks = suggestions.flatMap(id => {
      const row = remaining.get(id)
      if (!row) return []
      remaining.delete(id)
      return [row]
    })
    take(out, 'commands', [...picks, ...remaining.values()], 6, 'Suggestions')
    return out
  }
  // A precise command goes before loosely matching channels and people.
  // Keep the same eight-row budget and avoid duplicating keyboard targets.
  const direct = ranked.filter(x => x.direct && !x.item.disabled && !x.item.danger).slice(0, 3)
  take(out, 'commands', direct, 3)
  take(out, 'navigation', r(navigation()), 8)
  take(out, 'people', r(peopleItems(s, ctx, q, acct)), 5)
  take(
    out,
    'commands',
    ranked.filter(x => !direct.includes(x)),
    8 - direct.length,
    direct.length ? 'More commands' : 'Commands'
  )
  take(
    out,
    'messages',
    [
      ...messageItems(s, ctx, q, 6, acct),
      ...(contentOnly || acct.identities.coversView() ? [] : searchServerItem(s, q, acct)),
    ],
    7
  )
  return out
}

export const flatItems = (sections: Section[]) => sections.flatMap(x => x.items.map(i => i.item))
