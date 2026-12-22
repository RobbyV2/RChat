import { FORUMS_ENABLED } from '../forum/rules'
import { currentServer } from '../current_server'
import type { ContextMenuOptions } from '../store_types'
import { actionPress, openActionMenu } from '../actions/menu'
import {
  categoryStyleOf,
  channelGroups,
  roomGroups,
  separatorStyleOf,
  type SidebarMove,
} from '../categories'
import type { AccountSession } from '../client/session'
import type { P2pApp } from '../p2p/app/runtime'
import { roomBanner, viewCan } from '../p2p/roles'
import { ownsP2pServer } from '../p2p/server/types'
import { P } from '../p2p/state'
import { roomName, serverCalled, type ServerName } from '../names'
import { memberListFor, p2pMembersHidden } from '../member_list'
import { shownUser, type ShownPerson } from '../people'
import { hostedServerSeal } from '../sealing'
import {
  badgePings,
  myPerms,
  scopeMuted,
  unreadMentions,
  isUnread,
  canRemoveRequirement,
  serverAdminPerms,
  userRefFor,
} from '../selectors'
import { eachShownTyper, lookKnown } from '../server_profile'
import { badgeOf, mutedOf, type NotifyScope } from '../notify'
import { channelScope, serverScope } from '../p2p/app'
import { scopePings } from '../pings'
import { listedMentions, listedStore } from '../p2p/inbox_source'
import { p2pRowTypers } from '../typing_rows'
import { channelTarget } from '../viewing'
import { Perm, hasPerm, type CategoryStyle, type Channel, type SeparatorStyle } from '../types'
import { loaded as rulesLoaded, mayCreateInvite } from '../perms'
import { connectedPeerChannel, visibleVoiceUsers } from './voice'
import { hostedSwitches, roomSwitches } from './features'
import { invitePerms } from './invites'
import { defineFeature, notInDms } from './feature'
import { built, constant, type Live } from './live'
import { looksAt } from './looks'
import { HostedServer, P2pRoom } from './place'

// A channel of a server or room as its list shows it; `key` names it to the place.
export interface ChannelEntry {
  announcement?: boolean
  forum?: boolean
  key: string
  name: string
  topic?: string
  kind: 'text' | 'forum' | 'voice'
  // Only some members see it.
  private: boolean
  // The channel on screen.
  active: boolean
  // A voice channel you are connected to.
  connected: boolean
}

// A decorative line between the channels of a list; `key` names it to the place.
export interface SeparatorEntry {
  key: string
  label: string
  style: SeparatorStyle
}

// A row of a channel list: a channel, or a separator between channels.
export type ListEntry =
  { kind: 'channel'; channel: ChannelEntry } | { kind: 'separator'; separator: SeparatorEntry }

export interface CategoryEntry {
  key: string
  name: string
  style: CategoryStyle
  open: boolean
  channels: ChannelEntry[]
  // The channels with the separators between them.
  rows: ListEntry[]
}

// What heads a server's sidebar: what the server is called and how, and what its header offers.
export interface PlaceHead {
  glyph?: import('./about').AboutGlyph
  name: ServerName
  // The app's own server shows the logo in place of its name.
  logo: boolean
  banner: string | null
  nameColor: string | null
  // The server lives on its members' devices.
  peer: boolean
  // What it keeps is stored sealed.
  stored: boolean
  // The line under the name; null without one.
  line: string | null
  canInvite: boolean
  // Whether the reader may open the server's settings.
  canSet: boolean
  // When the server was made, unix seconds; null where it is not known.
  createdAt: number | null
  members: number
}

export interface ChannelsState {
  // False while the place's channels are not here yet.
  ready: boolean
  // The names are your own text.
  ownPlace: boolean
  // Whether you may add, move and rename channels.
  canManage: boolean
  uncategorized: ChannelEntry[]
  // The channels outside any category with the separators between them.
  loose: ListEntry[]
  categories: CategoryEntry[]
  // What the list says with no channel to show.
  empty: string | null
}

// Someone typing in a channel, under the name that channel shows.
export interface ChannelTyper {
  who: string
  name: string
  // Null when this viewer cannot see member pictures in the channel.
  person: ShownPerson | null
}

// The unread, typing and mute state at the end of a text channel's row.
export interface ChannelEnding {
  // What the notification settings know the channel as.
  scope: NotifyScope
  muted: boolean
  // The row stands out while something there is unread.
  bold: boolean
  pings: number
  mentioned?: boolean
  // Whether there are unread messages, including in muted channels.
  unread: boolean
  typers: readonly ChannelTyper[]
}

export const showChannelUnread = (row: ChannelEnding, showMuted: boolean) =>
  row.unread && (!row.muted || showMuted)

export interface EndingsState {
  of: ReadonlyMap<string, ChannelEnding>
  voices: ReadonlyMap<string, readonly ShownPerson[]>
  // People whose look in `server` still needs to be loaded.
  ask: readonly string[]
  server: string | null
}

const NO_NAMES: readonly string[] = []

export const noEndings: Live<EndingsState> = constant({
  of: new Map(),
  voices: new Map(),
  ask: NO_NAMES,
  server: null,
})

// The name being typed in the list: for a new channel (in `category`, or outside any), or for a
// channel being renamed.
export type ChannelDraft = {
  name: string
  // The longest name the place takes; null where the field holds no limit.
  max: number | null
} & (
  | {
      mode: 'create'
      category: string | null
      kind: 'text' | 'voice' | 'forum'
      forums?: boolean
      // Whether the new text channel takes only text; null where there is no such choice.
      textOnly: boolean | null
    }
  | { mode: 'rename'; key: string }
)

export interface Channels {
  state: Live<ChannelsState>
  // Null while the server is not here yet.
  head: Live<PlaceHead | null>
  headMenu: (x: number, y: number) => void
  openSettings: () => void
  invite: () => void
  ends: Live<EndingsState>
  move: (move: SidebarMove) => void
  draft: Live<ChannelDraft | null>
  // Opens the field that names a new channel in `category` (null: outside any).
  startCreate: (category: string | null) => void
  startRename: (key: string) => void
  // Asks for a new category's name, from a control at a point.
  addCategory: (x: number, y: number) => void
  nameDraft: (name: string) => void
  setDraftKind: (kind: 'text' | 'voice' | 'forum') => void
  setDraftTextOnly: (on: boolean) => void
  // Makes or renames the channel as the field says; nothing with an empty name.
  submitDraft: () => void
  dropDraft: () => void
  // Shows a text channel.
  open: (key: string) => void
  setOpen: (category: string, open: boolean) => void
  channelMenu: (key: string, x: number, y: number, options?: ContextMenuOptions) => void
  categoryMenu: (key: string, x: number, y: number, options?: ContextMenuOptions) => void
  separatorMenu: (key: string, x: number, y: number) => void
}

const WAITING: ChannelsState = {
  ready: false,
  ownPlace: false,
  canManage: false,
  uncategorized: [],
  loose: [],
  categories: [],
  empty: null,
}

// The list of a place whose channels are not here.
export const noChannels: Live<ChannelsState> = constant(WAITING)

// The channels a folded category still shows.
export const unfolded = (category: CategoryEntry) =>
  category.open ? category.channels : category.channels.filter(c => c.active || c.connected)

// The rows a folded category still shows: those channels, without separators.
export const unfoldedRows = (category: CategoryEntry) =>
  category.open
    ? category.rows
    : category.rows.filter(r => r.kind === 'channel' && (r.channel.active || r.channel.connected))

const hosted = (account: AccountSession, server: string): Channels => {
  const { store } = account
  const people = looksAt(HostedServer.open(account, server))
  const subscribeViewing = (changed: () => void) => {
    const stops = [store.subscribe(changed), account.viewing.useViewing.subscribe(changed)]
    return () => stops.forEach(stop => stop())
  }
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          s.servers[server],
          s.view?.kind === 'channel' && s.view.server === server ? s.view.channelId : null,
          s.layout.collapsed[server],
          s.voice?.channelId ?? null,
          myPerms(s, server),
          s.me?.username ?? null,
          s.me?.servers,
          !!currentServer(s, server),
          account.viewing.useViewing.getState().revision,
        ] as const
      },
      ([detail, active, collapsed, voice, perms, me, mine, currentLabels]): ChannelsState => {
        if (!detail) return WAITING
        const canManage = hasPerm(perms, Perm.ManageChannels)
        const groups = channelGroups(detail, canManage)
        const shut = new Set(collapsed ?? [])
        const entry = (c: (typeof detail.channels)[number]): ChannelEntry => ({
          ...(c.announcement ? { announcement: true } : {}),
          ...(c.kind === 'forum' ? { forum: true } : {}),
          key: String(c.id),
          name: c.name,
          ...(c.topic &&
          currentLabels &&
          account.viewing.canView(channelTarget(me, 'instance', server, c, account.conn))
            ? { topic: c.topic }
            : {}),
          kind: c.kind === 'voice' ? 'voice' : c.kind === 'forum' ? 'forum' : 'text',
          private: !!c.restrict_view,
          active: c.id === active,
          connected: c.id === voice,
        })
        const rows = (items: typeof groups.loose): ListEntry[] =>
          items.map(i =>
            i.kind === 'channel'
              ? { kind: 'channel', channel: entry(i.channel) }
              : {
                  kind: 'separator',
                  separator: {
                    key: String(i.separator.id),
                    label: i.separator.label,
                    style: separatorStyleOf(i.separator.style),
                  },
                }
          )
        return {
          ready: true,
          ownPlace:
            me !== null && (mine?.find(x => x.name === server)?.creator ?? detail.creator) === me,
          canManage,
          uncategorized: groups.uncategorized.map(entry),
          loose: rows(groups.loose),
          categories: groups.categories.map(g => ({
            key: String(g.category.id),
            name: g.category.name,
            style: categoryStyleOf(g.category.style),
            open: !shut.has(g.category.id),
            channels: g.channels.map(entry),
            rows: rows(g.items),
          })),
          empty: null,
        }
      }
    )
  const ends = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        return [
          s.servers[server]?.channels,
          s.reads,
          s.notifyPrefs,
          badgePings(s),
          s.typingOn,
          s.typing,
          s.blocked,
          s.members,
          s.memberInfo,
          s.servers[server],
          s.me,
          s.settings,
          s.dms,
          s.voiceUsers,
          account.viewing.useViewing.getState().revision,
          rulesLoaded(),
        ] as const
      },
      ([listed, , , pings]): EndingsState => {
        const s = initial ? store.getInitialState() : store.getState()
        const of = new Map<string, ChannelEnding>()
        const voices = new Map<string, ShownPerson[]>()
        const ask = new Set<string>()
        const hidden = memberListFor(s, server)
        const calls = hostedSwitches(s, server).part('calls')
        const membersVisible = (channel: Channel) => rulesLoaded() && hidden(channel) === null
        for (const c of listed ?? []) {
          if (c.kind === 'voice') {
            const users = visibleVoiceUsers(
              account,
              s.me?.username ?? null,
              server,
              c,
              s.voiceUsers[c.id]
            )
            if (!users.length || !calls || !membersVisible(c)) continue
            for (const who of users) if (!lookKnown(s, server, who)) ask.add(who)
            voices.set(
              String(c.id),
              users.map(who => people.person(who, initial))
            )
            continue
          }
          const scope: NotifyScope = { kind: 'channel', id: c.id, server }
          const typing = s.typing[`c${c.id}`]
          const typers: ChannelTyper[] = []
          if (
            s.typingOn &&
            typing &&
            account.viewing.canView(
              channelTarget(s.me?.username ?? null, 'instance', server, c, account.conn)
            )
          ) {
            const pictures = membersVisible(c)
            const missing = eachShownTyper(s, server, typing, s.blocked, (who, name, look) => {
              typers.push({
                who,
                name,
                person: pictures ? shownUser(userRefFor(s, who), look) : null,
              })
            })
            if (pictures) for (const who of missing) ask.add(who)
          }
          of.set(String(c.id), {
            scope,
            muted: scopeMuted(s, scope),
            bold: false,
            pings: scopePings(pings, `c${c.id}`),
            mentioned: unreadMentions(s).scopes.has(`c${c.id}`),
            unread: isUnread(s, `c${c.id}`),
            typers,
          })
        }
        return { of, voices, ask: ask.size ? [...ask] : NO_NAMES, server }
      }
    )
  const edit = account.channelEdit
  const draft = built(
    () => [edit.getState().editing, edit.getState().name] as const,
    ([editing, name]): ChannelDraft | null =>
      editing === null || editing.server !== server
        ? null
        : editing.mode === 'rename'
          ? { mode: 'rename', key: String(editing.id), name, max: null }
          : {
              mode: 'create',
              category: editing.category === null ? null : String(editing.category),
              kind:
                editing.kind === 'voice' ? 'voice' : editing.kind === 'forum' ? 'forum' : 'text',
              ...(FORUMS_ENABLED ? { forums: true } : {}),
              textOnly: !!editing.textOnly,
              name,
              max: null,
            }
  )
  const head = (initial: boolean) =>
    built(
      () => {
        const s = initial ? store.getInitialState() : store.getState()
        const detail = s.servers[server]
        const me = s.me?.username ?? null
        return [
          detail?.display_name,
          detail?.icon_image,
          detail?.banner_color ?? null,
          detail?.name_color ?? null,
          detail !== undefined &&
            me !== null &&
            (s.me?.servers.find(x => x.name === server)?.creator ?? detail.creator) === me,
          hostedServerSeal(detail?.seal, false, s.settings).on,
          serverAdminPerms(s, server) !== 0n || canRemoveRequirement(s, server),
          !s.guest && !!s.me?.servers.some(x => x.name === server),
          detail?.created_at || null,
          detail?.member_count ?? 0,
        ] as const
      },
      ([
        name,
        image,
        banner,
        nameColor,
        own,
        stored,
        canSet,
        member,
        createdAt,
        members,
      ]): PlaceHead | null =>
        name === undefined
          ? null
          : {
              name: serverCalled(name, own),
              ...(image ? { glyph: { kind: 'hosted' as const, server, displayName: name } } : {}),
              logo: server === 'rchat',
              banner,
              nameColor,
              peer: false,
              stored,
              line: null,
              canInvite: member,
              canSet,
              createdAt,
              members,
            }
    )
  const detail = () => store.getState().servers[server]
  return {
    move: move => {
      const s = store.getState()
      if (move.kind === 'category') s.moveCategory(server, Number(move.key), move.index)
      else {
        const category = move.category === null ? null : Number(move.category)
        if (move.kind === 'channel') s.moveChannel(server, Number(move.key), category, move.index)
        else s.moveSeparator(server, Number(move.key), category, move.index)
      }
    },
    draft: { get: draft, subscribe: changed => edit.subscribe(changed) },
    startCreate: category => {
      const id = category === null ? null : Number(category)
      if (id !== null) store.getState().setCategoriesCollapsed(server, [id], false)
      edit.getState().start({ mode: 'create', server, kind: 'text', category: id }, '')
    },
    startRename: key => {
      const channel = detail()?.channels.find(c => String(c.id) === key)
      if (channel) edit.getState().start({ mode: 'rename', server, id: channel.id }, channel.name)
    },
    nameDraft: name => edit.getState().setName(name),
    setDraftKind: kind => {
      edit.getState().setKind(kind)
    },
    setDraftTextOnly: on => edit.getState().setTextOnly(on),
    submitDraft: () => {
      const { editing, name, stop } = edit.getState()
      const trimmed = name.trim()
      stop()
      if (!editing || editing.server !== server || !trimmed) return
      if (editing.mode === 'rename') void store.getState().renameChannel(editing.id, trimmed)
      else
        void store
          .getState()
          .createChannel(
            server,
            trimmed,
            editing.kind,
            editing.category,
            editing.kind === 'text' && editing.textOnly
          )
    },
    dropDraft: () => edit.getState().stop(),
    ends: {
      get: ends(false),
      initial: ends(true),
      subscribe: subscribeViewing,
    },
    state: {
      get: state(false),
      initial: state(true),
      subscribe: subscribeViewing,
    },
    head: {
      get: head(false),
      initial: head(true),
      subscribe: changed => store.subscribe(changed),
    },
    headMenu: (x, y) =>
      openActionMenu(x, y, { kind: 'server', server, folder: null, at: 0 }, undefined, account),
    openSettings: () => store.getState().openDialog({ kind: 'server_settings', server }),
    invite: () => {
      const s = store.getState()
      if (s.servers[server] && mayCreateInvite(invitePerms(s, server), 'link'))
        s.openDialog({ kind: 'server_invite', server })
      else if (serverAdminPerms(s, server) !== 0n)
        s.openDialog({ kind: 'server_settings', server, section: 'invites' })
      else
        actionPress(
          'server_copy_invite',
          { kind: 'server', server, folder: null, at: 0 },
          account
        )?.(0, 0)
    },
    addCategory: (x, y) =>
      actionPress(
        'server_create_category',
        { kind: 'server', server, folder: null, at: 0 },
        account
      )?.(x, y),
    open: key => void store.getState().openChannel(server, Number(key)),
    setOpen: (category, open) =>
      store.getState().setCategoriesCollapsed(server, [Number(category)], !open),
    channelMenu: (key, x, y, options) => {
      const channel = detail()?.channels.find(c => String(c.id) === key)
      if (channel) openActionMenu(x, y, { kind: 'channel', server, channel }, options, account)
    },
    categoryMenu: (key, x, y, options) => {
      const category = detail()?.categories?.find(c => String(c.id) === key)
      if (category) openActionMenu(x, y, { kind: 'category', server, category }, options, account)
    },
    separatorMenu: (key, x, y) => {
      const separator = detail()?.separators?.find(s => String(s.id) === key)
      if (separator)
        openActionMenu(x, y, { kind: 'separator', server, separator }, undefined, account)
    },
  }
}

const peer = (app: P2pApp, room: string): Channels => {
  const { useP2p, p2pServer } = app
  const people = looksAt(P2pRoom.open(app, room))
  // The categories folded here; a room's list keeps them only while it is open.
  let shut: ReadonlySet<string> = new Set()
  const listeners = new Set<() => void>()
  const state = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        const a = initial ? app.owner.store.getInitialState() : app.owner.store.getState()
        return [
          s.servers[room],
          s.server?.room === room ? (s.server.ch ?? null) : null,
          s.me,
          shut,
          connectedPeerChannel(room, s.voice, !!(a.call || a.voice)),
          s.account,
          app.owner.viewing.useViewing.getState().revision,
        ] as const
      },
      ([v, active, me, folded, voice, account]): ChannelsState => {
        if (!v) return WAITING
        const canManage = viewCan(v, P.ManageChannels)
        const shown = v.channels.filter(
          c => c.kind === 'text' || c.kind === 'voice' || (FORUMS_ENABLED && c.kind === 'forum')
        )
        const groups = roomGroups(
          { channels: shown, categories: v.categories, separators: v.separators },
          canManage
        )
        const entry = (c: (typeof shown)[number]): ChannelEntry => ({
          ...(c.announcement ? { announcement: true } : {}),
          key: c.id,
          ...(c.kind === 'forum' ? { forum: true } : {}),
          name: c.name,
          ...(c.topic && app.owner.viewing.canView(app.listedChannelTarget(account, room, c))
            ? { topic: c.topic }
            : {}),
          kind: c.kind === 'voice' ? 'voice' : 'text',
          private: !!c.restrict_view,
          active: c.id === active,
          connected: c.id === voice,
        })
        const rows = (items: typeof groups.loose): ListEntry[] =>
          items.map(i =>
            i.kind === 'channel'
              ? { kind: 'channel', channel: entry(i.channel) }
              : {
                  kind: 'separator',
                  separator: {
                    key: i.separator.id,
                    label: i.separator.label,
                    style: separatorStyleOf(i.separator.style),
                  },
                }
          )
        return {
          ready: true,
          ownPlace: ownsP2pServer(v, me),
          canManage,
          uncategorized: groups.uncategorized.map(entry),
          loose: rows(groups.loose),
          categories: groups.categories.map(g => ({
            key: g.category.id,
            name: g.category.name,
            style: categoryStyleOf(g.category.style),
            open: !folded.has(g.category.id),
            channels: g.channels.map(entry),
            rows: rows(g.items),
          })),
          empty:
            shown.length > 0
              ? null
              : v.me === null
                ? 'Waiting for the server to arrive from a member…'
                : 'No channels yet.',
        }
      }
    )
  const ends = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        const site = initial ? app.owner.store.getInitialState() : app.owner.store.getState()
        return [
          s.servers[room]?.channels,
          s.servers[room]?.chans,
          s.serverTyping,
          s.contacts,
          site.notifyPrefs,
          site.typingOn,
          s.servers[room],
          s.me,
          site.settings,
          app.owner.viewing.useViewing.getState().revision,
          rulesLoaded(),
          listedMentions(app, s),
        ] as const
      },
      ([listed, chans, typing, contacts, prefs, typingOn, view, me, settings]): EndingsState => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        const calls = roomSwitches(view, settings).part('calls')
        const membersVisible = (channel: string) =>
          !!(
            view?.memberList &&
            view.me === 'join' &&
            me &&
            rulesLoaded() &&
            p2pMembersHidden(view, me, channel, settings.member_lists !== false) === null
          )
        const now = app.owner.time.now()
        const blocked = new Set(contacts.filter(c => c.state === 'blocked').map(c => c.ik))
        const whole = mutedOf(prefs, serverScope(room), now)
        const of = new Map<string, ChannelEnding>()
        const voices = new Map<string, ShownPerson[]>()
        for (const c of listed ?? []) {
          if (c.kind === 'voice') {
            const seats = view?.voice?.[c.id]
            if (seats?.length && calls && app.peerVisible(s, room, c.id) && membersVisible(c.id))
              voices.set(
                c.id,
                seats.map(seat => people.person(seat.ik))
              )
            continue
          }
          if (c.kind !== 'text' && c.kind !== 'forum') continue
          const counts = chans?.[c.id]
          const scope = channelScope(room, c.id)
          const muted = mutedOf(prefs, scope, now) || whole
          const unread = !!counts?.unread
          const keys = typing[`${room}/${c.id}`]
          let typers: ChannelTyper[] = []
          if (typingOn && keys?.length && app.peerVisible(s, room, c.id)) {
            const pictures = membersVisible(c.id)
            typers = p2pRowTypers(keys, blocked, who => ({
              who,
              name: app.memberName(room, who),
              person: pictures ? people.person(who) : null,
            }))
          }
          of.set(c.id, {
            scope,
            muted,
            bold: unread && !muted,
            pings: counts && badgeOf(prefs, scope) ? counts.pings : 0,
            mentioned:
              !!counts?.pings &&
              badgeOf(prefs, scope) &&
              listedMentions(app, s).has(`${room}/${c.id}`),
            unread,
            typers,
          })
        }
        return { of, voices, ask: NO_NAMES, server: null }
      }
    )
  let drafted: ChannelDraft | null = null
  const draftListeners = new Set<() => void>()
  const setDraft = (next: ChannelDraft | null) => {
    drafted = next
    for (const changed of [...draftListeners]) changed()
  }
  const fold = (category: string, open: boolean) => {
    const next = new Set(shut)
    if (open) next.delete(category)
    else next.add(category)
    shut = next
    for (const changed of [...listeners]) changed()
  }
  const head = (initial: boolean) =>
    built(
      () => {
        const s = initial ? useP2p.getInitialState() : useP2p.getState()
        return [s.servers[room], s.me, s.seal.everything] as const
      },
      ([v, me, sealAll]): PlaceHead | null =>
        v === undefined
          ? null
          : {
              name: roomName(v.name, ownsP2pServer(v, me)),
              ...(v.about?.pic
                ? {
                    glyph: {
                      kind: 'room' as const,
                      seed: room,
                      name: v.name,
                      icon: v.about.icon,
                      color: roomBanner(v) ?? null,
                      pic: v.about.pic,
                    },
                  }
                : {}),
              logo: false,
              banner: roomBanner(v) ?? null,
              nameColor: v.colors.name,
              peer: true,
              // Older cached room views may predate the local storage marker. Treat
              // those views as unsealed until the current room state arrives.
              stored: !!v.store?.on || sealAll,
              line: `${v.online} of ${v.joined} online`,
              canInvite: viewCan(v, P.Invite),
              canSet: v.me === 'join',
              createdAt: v.createdAt ?? null,
              members: v.joined,
            }
    )
  const view = () => useP2p.getState().servers[room]
  return {
    move: move => void p2pServer.moveInList(room, move),
    draft: {
      get: () => drafted,
      subscribe: changed => {
        draftListeners.add(changed)
        return () => void draftListeners.delete(changed)
      },
    },
    startCreate: category => {
      if (category !== null) fold(category, true)
      setDraft({
        mode: 'create',
        category,
        kind: 'text',
        ...(FORUMS_ENABLED ? { forums: true } : {}),
        textOnly: null,
        name: '',
        max: app.p2p.limits().server.nameMax,
      })
    },
    startRename: key => {
      const channel = view()?.channels.find(c => c.id === key)
      if (channel)
        setDraft({ mode: 'rename', key, name: channel.name, max: app.p2p.limits().server.nameMax })
    },
    nameDraft: name => {
      if (drafted) setDraft({ ...drafted, name })
    },
    setDraftKind: kind => {
      if (drafted?.mode === 'create') setDraft({ ...drafted, kind })
    },
    setDraftTextOnly: () => {},
    submitDraft: () => {
      const made = drafted
      setDraft(null)
      const name = made?.name.trim()
      if (!made || !name) return
      if (made.mode === 'rename') {
        void p2pServer.editChannel(room, made.key, { name })
        return
      }
      const adding =
        made.category === null
          ? p2pServer.addChannel(room, name, made.kind)
          : p2pServer.addChannelIn(room, name, made.category, made.kind)
      void adding.then(id => {
        if (
          id &&
          (made.kind === 'text' ||
            (made.kind === 'forum' && useP2p.getState().server?.room === room))
        )
          void p2pServer.openChannel(id)
      })
    },
    dropDraft: () => setDraft(null),
    ends: {
      get: ends(false),
      initial: ends(true),
      subscribe: changed => {
        const stops = [
          useP2p.subscribe(changed),
          app.owner.store.subscribe(changed),
          app.owner.viewing.useViewing.subscribe(changed),
          listedStore(app).subscribe(changed),
        ]
        return () => stops.forEach(stop => stop())
      },
    },
    state: {
      get: state(false),
      initial: state(true),
      subscribe: changed => {
        listeners.add(changed)
        const stops = [
          useP2p.subscribe(changed),
          app.owner.store.subscribe(changed),
          app.owner.viewing.useViewing.subscribe(changed),
        ]
        return () => {
          listeners.delete(changed)
          stops.forEach(stop => stop())
        }
      },
    },
    head: {
      get: head(false),
      initial: head(true),
      subscribe: changed => useP2p.subscribe(changed),
    },
    headMenu: (x, y) => {
      const v = view()
      if (v)
        openActionMenu(
          x,
          y,
          { kind: 'p2p_server', v, folder: null, at: 0 },
          undefined,
          app.owner,
          app
        )
    },
    openSettings: () => app.p2p.openDialog({ kind: 'server_settings', room }),
    invite: () => app.p2p.openDialog({ kind: 'server_invite', room }),
    addCategory: (x, y) => {
      const v = view()
      if (v)
        actionPress(
          'server_create_category',
          { kind: 'p2p_server', v, folder: null, at: 0 },
          app.owner,
          app
        )?.(x, y)
    },
    open: key => void p2pServer.openChannel(key),
    setOpen: fold,
    channelMenu: (key, x, y, options) => {
      const v = view()
      const ch = v?.channels.find(c => c.id === key)
      if (v && ch) openActionMenu(x, y, { kind: 'p2p_channel', v, ch }, options, app.owner, app)
    },
    categoryMenu: (key, x, y, options) => {
      const v = view()
      const cat = v?.categories.find(c => c.id === key)
      if (v && cat) openActionMenu(x, y, { kind: 'p2p_category', v, cat }, options, app.owner, app)
    },
    separatorMenu: (key, x, y) => {
      const v = view()
      const sep = v?.separators.find(s => s.id === key)
      if (v && sep)
        openActionMenu(x, y, { kind: 'p2p_separator', v, sep }, undefined, app.owner, app)
    },
  }
}

// The channels of a server or a room, in their categories.
export const channels = defineFeature<Channels>('channels', {
  hostedServer: place => hosted(place.account, place.server),
  p2pRoom: place => peer(place.app, place.room),
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
