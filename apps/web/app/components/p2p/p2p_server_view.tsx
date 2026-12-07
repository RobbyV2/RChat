'use client'
import { useChannelKeys, useRailKeys, useServerKeys } from '../channel_keys'
import { FollowNotice } from '../channel_follows'
import { TicketBar } from '../tickets/bar'
import { ServerCommands } from '../server_commands'
import { ChannelHeading } from '../channel_topic'
import { roomSwitches } from '../../lib/place/features'
import { Name, useNameLabel, useNameLabels } from '../name'
import { labelList, labelWith, roomName, p2pName, unnamed, notAName } from '../../lib/names'
import { identityPerson } from '../../lib/people'
import { PeerActorTag } from '../view_actor'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'
import type { P2pApp } from '../../lib/p2p/app/runtime'

import { client } from '../../lib/client/client'
import { useAccount } from '../../lib/client/react'
import { ChannelCanContext, useChannelCan } from '../../lib/place/use_rights'
import { PlaceProvider, useLive, useP2pRoom } from '../../lib/place/react'
import { featureAt, isUnsupported } from '../../lib/place/feature'
import { channels as channelsFeature, noChannels } from '../../lib/place/channels'
import { PlaceHeader } from '../server_header'
import { ChannelList } from '../channel_list'
import { VoiceRow } from '../voice_row'
import { Button, IconButton, LinkButton, Tile } from '../controls'
import MemberSidebar from '../member_sidebar'

import { useMemo, type CSSProperties } from 'react'
import {
  Clock,
  Folder as FolderIcon,
  FolderOpen,
  Lock,
  Menu,
  Plus,
  Search,
  Users,
  Waypoints,
} from 'lucide-react'
import { useStore } from '../../lib/store'
import { allPings } from '../../lib/selectors'
import { P2P_SERVER_INTRO } from '../../lib/home'
import { serverScope } from '../../lib/p2p/app'
import { displayName } from '../../lib/p2p/contacts'
import { serverPings, serverUnread, serverMentioned } from '../../lib/p2p/alerts'
import { listedMentions, listedStore } from '../../lib/p2p/inbox_source'
import { unreadTarget } from '../../lib/unread_edges'
import type { MemberView, ServerView } from '../../lib/p2p/server'
import { ownsP2pServer } from '../../lib/p2p/server/types'
import { mutedOf } from '../../lib/notify'
import {
  folderKey,
  railEntries,
  railItems,
  railKeys,
  serverKey,
  type Folder,
} from '../../lib/nav_layout'
import { folderStyle } from '../../lib/folder_colors'
import { ctxFor } from '../../lib/actions/ctx'
import { registerAppActions } from '../../lib/actions'
import { menuItems, openActionMenu } from '../../lib/actions/menu'
import { peerServer } from '../../lib/actions/p2p_server'
import { P2pRoom } from '../../lib/place/place'
import type { DropTarget } from '../../lib/drag'
import { AboutLine, ServerIcon } from '../server_about'
import { P2pServerGlyph } from './p2p_server_glyph'
import { longPress } from '../context_menu'
import { PingBadge, RailPingBadge, pingLabel } from '../ping_badge'
import { RailVoiceBadge, useP2pVoice } from '../rail_voice_badge'
import { voiceLabel } from '../../lib/voice_rail'
import { MutedIcon } from '../notify_menu'
import { PinsButton } from '../pins'
import { ThreadsButton } from '../threads'
import { HeaderMore } from '../header_more'
import { Masked } from '../ui'
import { Row, Stack, Surface, Inset, Grid } from '../layout'
import { KeyAvatar, P2pBadge } from './p2p_badge'
import { ElsewhereNotice } from './p2p_home'
import { ServerNotices } from './p2p_server_flows'
import { SYNCING_TEXT } from '../../lib/p2p/flows'
import { P2pChatBody, P2pIntro } from './p2p_chat'
import { VoiceDock, VoiceGrid } from '../voice_grid'
import { MemberCard } from './p2p_server_roles'
import { hex, roomBanner } from '../../lib/p2p/roles'
import { slowTitle } from '../../lib/slowmode'
import { serversLoading } from '../../lib/p2p/conversations'
import { ChannelListSkeleton, Held, MessageListSkeleton, ServerRailSkeleton } from '../skeletons'

// P2P servers in the app: their group at the bottom of the rail (dashed rings, the Waypoints
// badge, folders of their own), and the open server: channels, the channel's messages and the
// member list, laid out like an instance server.

// ----- Counts -----

export { serverPings, serverUnread }

function useListedMentions(identity: P2pApp) {
  const useListed = listedStore(identity)
  useP2p(s => s.countsLoaded)
  return useListed(() => listedMentions(identity, identity.useP2p.getState()))
}

// Unread channels that show it: muted channels (or a muted server) don't.

// ----- Rail -----

const P2P_SERVER = serverKey('')
const P2P_FOLDER = folderKey('')

const strip = (key: string | null, prefix: string) =>
  key?.startsWith(prefix) ? key.slice(prefix.length) : null

// Drops only land in P2P zones, so P2P servers never mix with instance ones.
const P2P_ZONES = (zone: string) => zone === 'p2p' || zone.startsWith('p2p:')

const zoneOfFolder = (id: string) => `p2p:${id}`

const dropServer =
  (identity: P2pApp) =>
  (room: string, { zone, index, onto }: DropTarget) => {
    const { p2pRail } = identity

    const folder = strip(onto, P2P_FOLDER)
    const target = strip(onto, P2P_SERVER)
    const into = zone.startsWith('p2p:') ? zone.slice(4) : null
    if (folder !== null) p2pRail.addToFolder(room, folder)
    else if (target !== null) p2pRail.merge(room, target)
    else if (into !== null) p2pRail.moveIntoFolder(room, into, index)
    else p2pRail.move(room, index)
  }

// The tile's ring is dashed and a Waypoints badge sits on it: this server lives on its members'
// devices.
function P2pServerTile({ v, folder, at }: { v: ServerView; folder: string | null; at: number }) {
  const identity = useP2pApp()!
  const { p2pServer } = identity

  const acct = useAccount()

  const active = useP2p(s => s.server?.room === v.id)
  const prefs = useStore(s => s.notifyPrefs)
  const pings = serverPings(v, prefs)
  const unread = serverUnread(v, prefs)
  const mentioned = serverMentioned(v, prefs, useListedMentions(identity))
  const voice = useP2pVoice([v.id])
  const muted = mutedOf(prefs, serverScope(v.id), acct.time.now())
  const parent = folder === null ? null : zoneOfFolder(folder)
  const own = useP2p(s => ownsP2pServer(v, s.me))
  const called = useNameLabel(roomName(v.name, own))
  return (
    <Tile
      data-p2p-tile
      data-p2p-server={v.id}
      data-unread-target={unreadTarget(unread, mentioned, muted)}
      aria-current={active ? 'page' : undefined}
      onClick={() => p2pServer.open(v.id)}
      {...longPress(
        (x, y) =>
          openActionMenu(x, y, { kind: 'p2p_server', v, folder, at }, undefined, acct, identity),
        {
          group: 'p2prail',
          key: serverKey(v.id),
          zones: P2P_ZONES,
          onto: key => key !== (parent ? folderKey(folder as string) : null),
          onDrop: target => dropServer(identity)(v.id, target),
        }
      )}
      data-drop-onto={folder === null ? 'Create folder' : undefined}
      tone={active ? 'p2p-server-active' : 'p2p-server'}
      label={labelWith`${called}, peer-to-peer${voiceLabel(voice)}`}
      tooltip={labelWith`${called}, peer-to-peer${unnamed(muted ? ', muted' : '')}${pings ? labelWith`, ${pingLabel(pings)}` : unnamed('')}${voiceLabel(voice)}`}
    >
      <span
        className={`flex h-full w-full items-center justify-center rounded-inherit ${muted && !active ? 'opacity-50' : ''}`}
      >
        <P2pServerGlyph pic={v.about.pic}>
          <ServerIcon
            seed={v.id}
            name={v.name}
            kind={v.about.icon}
            color={roomBanner(v)}
            own={own}
            framed={active}
          />
        </P2pServerGlyph>
      </span>
      <span
        aria-hidden
        className="absolute -right-1 -bottom-1 flex size-4.5 items-center justify-center rounded-full border-2 border-rail-cut bg-tertiary text-on-tertiary"
      >
        <Waypoints size={9} strokeWidth={2.5} />
      </span>
      <MutedIcon
        scope={serverScope(v.id)}
        size={10}
        className="absolute -bottom-1 -left-1 size-5 items-center justify-center rounded-full border-2 border-rail-cut bg-surface-container-highest text-on-surface-variant"
      />
      {pings > 0 ? (
        <RailPingBadge count={pings} />
      ) : (
        unread && (
          <span
            title="Unread messages"
            aria-hidden
            className="absolute -top-1 -right-1 h-3 w-3 rounded-full border-2 border-rail-cut bg-error"
          />
        )
      )}
      <RailVoiceBadge count={voice} />
    </Tile>
  )
}

function P2pFolderEntryBody({
  folder,
  list,
  at,
}: {
  folder: Folder
  list: ServerView[]
  at: number
}) {
  const identity = useP2pApp()!
  const { p2pRail } = identity

  const acct = useAccount()

  const prefs = useStore(s => s.notifyPrefs)
  const unread = !folder.open && list.some(v => serverUnread(v, prefs))
  const mentions = useListedMentions(identity)
  const mentioned = !folder.open && list.some(v => serverMentioned(v, prefs, mentions))
  const pings = folder.open ? 0 : list.reduce((n, v) => n + serverPings(v, prefs), 0)
  const voice = useP2pVoice(folder.open ? [] : list.map(v => v.id))
  const say = useNameLabels()
  const label =
    (folder.name ? notAName(folder.name) : null) ??
    say.line(
      'Folder',
      () => labelWith`P2P folder: ${labelList(list.map(v => say(roomName(v.name))))}`
    )
  const theme = useStore(s => s.theme)
  const style = folderStyle(folder.color, theme) as CSSProperties | undefined
  const header = {
    'data-unread-target': unreadTarget(unread, mentioned),
    label: labelWith`${label}${voiceLabel(voice)}`,
    'aria-expanded': folder.open,
    'data-drop-onto': 'Add to folder',
    'data-p2p-tile': '',
    onClick: () => p2pRail.toggleFolder(folder.id),
    ...longPress(
      (x, y) =>
        openActionMenu(x, y, { kind: 'folder', folder, p2p: true }, undefined, acct, identity),
      {
        group: 'p2prail',
        key: folderKey(folder.id),
        zones: zone => zone === 'p2p',
        onDrop: ({ index }) => p2pRail.moveFolder(folder.id, index),
      }
    ),
  }
  if (!folder.open)
    return (
      <Tile {...header} tone="p2p-folder" tint={style}>
        <Grid as="span" cols={2} gap="2xs" look="size-8 grid-rows-2">
          {list.slice(0, 4).map(v => (
            <span
              key={v.id}
              className="folder-mini flex min-h-0 min-w-0 items-center justify-center overflow-hidden rounded-md text-3xs leading-none font-semibold"
            >
              <P2pServerGlyph pic={v.about.pic}>
                <ServerIcon seed={v.id} name={v.name} kind={v.about.icon} color={roomBanner(v)} />
              </P2pServerGlyph>
            </span>
          ))}
        </Grid>
        <span
          aria-hidden
          className="absolute -right-1 -bottom-1 flex size-4.5 items-center justify-center rounded-full border-2 border-rail-cut folder-badge-p2p"
        >
          <FolderIcon size={9} strokeWidth={2.5} />
        </span>
        {pings > 0 ? (
          <RailPingBadge count={pings} />
        ) : (
          unread && (
            <span
              title="Unread messages"
              aria-hidden
              className="absolute -top-1 -right-1 h-3 w-3 rounded-full border-2 border-rail-cut bg-error"
            />
          )
        )}
        <RailVoiceBadge count={voice} />
      </Tile>
    )
  return (
    <div data-drag-box style={style} className="folder-group w-14 shrink-0 rounded-group">
      <Surface pad="2xs" gap="sm" tone="plain" radius="none" align="center">
        <Tile {...header} tone="p2p-folder-open">
          <FolderOpen size={22} />
        </Tile>
        <Stack
          data-drop-zone={zoneOfFolder(folder.id)}
          data-drop-label="Add to folder"
          gap="sm"
          align="center"
        >
          {list.map(v => (
            <P2pServerTile key={v.id} v={v} folder={folder.id} at={at} />
          ))}
        </Stack>
      </Surface>
    </div>
  )
}

// Create or join a P2P server: the second tile of the rail's P2P frame.
function P2pJoinTileBody() {
  const identity = useP2pApp()!
  const { p2p } = identity

  return (
    <Tile
      data-p2p-tile
      data-p2p-join
      onClick={() => p2p.openDialog({ kind: 'server_new' })}
      tone="p2p"
      label="Create or join a P2P server"
    >
      <Plus size={22} />
    </Tile>
  )
}

// The P2P servers of an identity as the rail lists them before its own order applies.
const byName = (servers: Record<string, ServerView>) =>
  Object.values(servers).sort((a, b) => (a.name < b.name ? -1 : 1))

// The P2P servers and folders, last in the rail under a dashed line.
function P2pServerRailBody({ actorLabel }: { actorLabel?: string }) {
  const identity = useP2pApp()!
  const enabled = useP2p(s => s.enabled)
  const servers = useP2p(s => s.servers)
  const layout = useP2p(s => s.layout)
  const loading = useP2p(serversLoading)
  const list = useMemo(() => byName(servers), [servers])
  if (!enabled || (!list.length && !loading)) return null
  const items = railItems(list, v => v.id, layout.servers)
  const section = (
    <>
      <div className="h-px w-8 shrink-0 border-t border-dashed border-tertiary" />
      {actorLabel && (
        <span
          data-peer-section
          title={actorLabel}
          aria-label={actorLabel}
          className="rounded-full outline-2 outline-offset-1 outline-dashed outline-tertiary"
        >
          <KeyAvatar
            person={identityPerson(identity.useP2p.getState().ik ?? identity.localId, 'own')}
            size={24}
            covered
          />
        </span>
      )}
      <Stack
        data-peer-section
        data-rail="p2p-servers"
        data-drop-zone="p2p"
        data-drop-label="Remove from folder"
        gap="sm"
        align="center"
        place="shrink-0"
      >
        {items.map((item, at) =>
          item.kind === 'server' ? (
            <P2pServerTile key={item.key} v={item.server} folder={null} at={at} />
          ) : (
            <P2pFolderEntry key={item.key} folder={item.folder} list={item.servers} at={at} />
          )
        )}
        {!list.length && <ServerRailSkeleton seed={identity.localId} few />}
      </Stack>
    </>
  )
  return list.length ? section : <Held>{section}</Held>
}

// ----- The open server -----

const useOpen = () => {
  const room = useP2p(s => s.server?.room ?? null)
  const v = useP2p(s => (s.server ? s.servers[s.server.room] : undefined))
  return { room, v }
}

function P2pServerSidebarBody() {
  const identity = useP2pApp()!

  const { room, v } = useOpen()
  const loading = useP2p(serversLoading)
  const place = useP2pRoom(room)
  const list = place ? featureAt(channelsFeature, place) : null
  const listed = list && !isUnsupported(list) ? list : null
  const listState = useLive(listed?.state ?? noChannels)
  useChannelKeys(listed)
  const serverRail = useMemo(
    () =>
      room === null
        ? null
        : {
            current: room,
            order: () => {
              const s = identity.useP2p.getState()
              return railKeys(byName(s.servers), x => x.id, s.layout.servers)
            },
            open: (id: string) => identity.p2pServer.open(id),
          },
    [room, identity]
  )
  useServerKeys(serverRail)
  useRailKeys({
    entries: () => {
      const s = identity.useP2p.getState()
      return railEntries(byName(s.servers), x => x.id, s.layout.servers)
    },
    open: id => identity.p2pServer.open(id),
  })
  if (!v || !listed)
    return (
      <aside className="flex h-full w-60 shrink-0 flex-col bg-surface-container-low md:w-pane-channels">
        {room && loading && <ChannelListSkeleton seed={room} header className="min-h-0 flex-1" />}
      </aside>
    )
  return (
    <aside
      data-p2p-sidebar
      className="flex h-full w-60 shrink-0 flex-col border-r border-dashed border-tertiary/40 bg-surface-container-low md:w-pane-channels"
    >
      <PlaceHeader channels={listed} />
      <PlaceProvider place={place ?? P2pRoom.open(identity, v.id)}>
        <ChannelList
          channels={listed}
          state={listState}
          voice={(entry, drag) => (
            <VoiceRow
              key={entry.key}
              channel={entry}
              drag={drag}
              own={listState.ownPlace}
              menu={(x, y, options) => listed.channelMenu(entry.key, x, y, options)}
            />
          )}
          rowProps={c => ({ 'data-p2p-channel': c.name })}
          categoryProps={category => ({ 'data-p2p-category': category.name })}
        />
      </PlaceProvider>
      <VoiceDock />
    </aside>
  )
}

// A member's menu (the settings and tests read its rows).
export const memberMenu = (
  v: ServerView,
  m: MemberView,
  acct = client.shown(),
  identity = acct.identities.viewed() ?? null
) => {
  registerAppActions()
  return menuItems(
    ctxFor(acct.store.getState(), { kind: 'p2p_member', v, m }, 'menu', acct, identity)
  )
}

// A member's menu with their card on top (roles, removable where we may).
export const openMemberMenu = (
  v: ServerView,
  m: MemberView,
  x: number,
  y: number,
  acct = client.shown(),
  identity = acct.identities.viewed() ?? null
) =>
  openActionMenu(
    x,
    y,
    { kind: 'p2p_member', v, m },
    {
      header: <MemberCard room={v.id} ik={m.ik} />,
    },
    acct,
    identity
  )

// The member list of the open room.
function P2pMemberListBody() {
  const identity = useP2pApp()!
  const room = useP2p(s => s.server?.room ?? null)
  if (room === null) return null
  return (
    <PlaceProvider place={P2pRoom.open(identity, room)}>
      <MemberSidebar />
    </PlaceProvider>
  )
}

const ServerIntro = () => (
  <P2pIntro id={P2P_SERVER_INTRO}>
    This server is stored only on its members&apos; devices. Messages reach you while a member who
    has them is online. The instance never sees them and doesn&apos;t filter them.
  </P2pIntro>
)

function P2pChannelPaneBody({
  onMenu,
  onMembers,
  membersOpen,
}: {
  onMenu: () => void
  onMembers: () => void
  membersOpen: boolean
}) {
  const identity = useP2pApp()!
  const { p2pSearch } = identity

  const acct = useAccount()

  const { room: openRoom, v } = useOpen()
  const loading = useP2p(serversLoading)
  const chat = useP2p(s => (s.chat?.ch ? s.chat : null))
  const openCh = useP2p(s => s.server?.ch ?? null)
  const me = useP2p(s => s.me)
  const reader = useP2p(s => s.reader)
  const elsewhere = useP2p(s => s.elsewhere)
  const searchOpen = useP2p(s => s.panel === 'search')
  const searchOn = useStore(
    s => roomSwitches(v, s.settings, openCh).part('message_search') !== null
  )
  const menuPings = useStore(allPings)
  const voiceCh = v?.channels.find(c => c.id === openCh && c.kind === 'voice')
  const channel = voiceCh ?? v?.channels.find(c => c.id === chat?.ch)
  const room = v?.id ?? ''
  const own = useP2p(s => ownsP2pServer(v, s.me))
  const held = useChannelCan(useP2pRoom(v?.id ?? null), chat?.ch ?? null)

  if (!v)
    return (
      <main className="flex min-w-0 flex-1 flex-col bg-surface">
        <Inset
          as="header"
          row
          pad="md"
          inset="sides"
          gap="sm"
          border="bottom"
          look="h-14"
          place="shrink-0"
        >
          <IconButton
            icon={Menu}
            label="Menu"
            onClick={onMenu}
            size="lg"
            tone="inherit"
            place="md:hidden"
          />
        </Inset>
        {openRoom && loading && <MessageListSkeleton seed={openRoom} className="min-h-0 flex-1" />}
      </main>
    )

  const others = v.members.some(m => m.m === 'join' && m.online && m.ik !== me)
  const header = (
    <Inset
      as="header"
      row
      pad="md"
      inset="sides"
      gap="sm"
      border="bottom"
      look="@container h-14"
      place="shrink-0"
    >
      <IconButton
        icon={Menu}
        label="Menu"
        tooltip={menuPings ? `Menu, ${pingLabel(menuPings)}` : 'Menu'}
        onClick={onMenu}
        size="lg"
        tone="inherit"
        place="relative md:hidden"
      >
        <PingBadge
          count={menuPings}
          className="absolute -top-1 -right-1.5 border-2 border-surface"
        />
      </IconButton>
      <PeerActorTag header />
      <ChannelHeading channel={channel} fallback={v.name} own={own}>
        {channel?.restrict_view && (
          <span
            title="Private channel"
            aria-label="Private channel"
            role="img"
            className="flex shrink-0 text-on-surface-variant"
          >
            <Lock size={14} />
          </span>
        )}
        {!!channel?.slow && (
          <span
            data-p2p-slow
            title={slowTitle(channel.slow)}
            aria-label={slowTitle(channel.slow)}
            role="img"
            className="flex shrink-0 text-on-surface-variant"
          >
            <Clock size={16} />
          </span>
        )}
      </ChannelHeading>
      <span className={voiceCh ? 'flex' : 'max-sm:hidden'}>
        <P2pBadge />
      </span>
      <Row gap="2xs" place="ml-auto shrink-0">
        {chat && !voiceCh && (
          <PlaceProvider place={P2pRoom.open(identity, room)}>
            <PinsButton narrowHidden />
            <ThreadsButton narrowHidden />
            <HeaderMore scope={null} search={false} />
          </PlaceProvider>
        )}
        {!v.readOnly && searchOn && (
          <IconButton
            icon={Search}
            label="Search"
            aria-pressed={searchOpen}
            onClick={() => (searchOpen ? p2pSearch.close() : p2pSearch.open())}
            size="lg"
            tone="inherit"
            pressed={searchOpen}
          />
        )}
        <IconButton
          icon={Users}
          label="Members"
          tooltip={membersOpen ? 'Hide members' : 'Show members'}
          aria-pressed={membersOpen}
          onClick={onMembers}
          size="lg"
          tone="inherit"
          pressed={membersOpen}
        />
      </Row>
    </Inset>
  )

  if (voiceCh && !v.readOnly && !v.upgraded && v.me === 'join')
    return (
      <main
        data-p2p-channel-pane
        data-p2p-voice-pane
        className="flex min-w-0 flex-1 flex-col bg-surface"
      >
        {header}
        <VoiceGrid
          key={`v${v.id}${voiceCh.id}`}
          place={P2pRoom.open(identity, v.id)}
          topicInHeader
          channel={voiceCh.id}
        />
      </main>
    )

  if ((reader || elsewhere) && !chat)
    return (
      <main data-p2p-channel-pane className="flex min-w-0 flex-1 flex-col bg-surface">
        {header}
        <Surface pad="lg" tone="plain" radius="none" place="mx-auto max-w-2xl">
          <ElsewhereNotice />
        </Surface>
      </main>
    )

  if (!chat || !channel) {
    const waiting = !v.readOnly && (v.me === null || v.joining)
    return (
      <main data-p2p-channel-pane className="flex min-w-0 flex-1 flex-col bg-surface">
        {header}
        <Surface pad="xl" tone="plain" radius="none" place="flex-1">
          <div className="flex flex-1 flex-col text-center text-on-surface-variant">
            <Stack gap="sm" align="center" justify="center" place="flex-1">
              {v.readOnly ? (
                <>
                  <span data-p2p-readonly className="text-sm">
                    {v.readOnly}
                  </span>
                  <LinkButton
                    onClick={() => peerServer.forIdentity(identity).confirmForget(v, acct)}
                  >
                    Remove from this device
                  </LinkButton>
                </>
              ) : waiting ? (
                <>
                  <span data-p2p-joining className="text-lg font-medium text-on-surface">
                    Joining <Masked text={v.name} own={own} />…
                  </span>
                  <span data-p2p-join-wait className="max-w-md text-sm">
                    {v.joinWait ??
                      'Waiting for a member to send the server. Someone who can invite must be online.'}
                  </span>
                  {v.syncing !== null && <span className="text-xs">{SYNCING_TEXT(v.syncing)}</span>}
                </>
              ) : (
                <span>No channel open.</span>
              )}
            </Stack>
          </div>
        </Surface>
      </main>
    )
  }

  return (
    <ChannelCanContext.Provider value={held}>
      <P2pChatBody
        chat={chat}
        header={header}
        above={
          <>
            <FollowNotice channel={channel.id} name={channel.name} />
            <TicketBar channel={channel.id} restricted={!!channel.restrict_view} />
            <ServerCommands channel={channel.id} server={v.name} />
            <ServerNotices v={v} />
          </>
        }
        intro={<ServerIntro />}
        peerFull={false}
        gap={v.gap}
        online={others}
        gapOffline="Older messages unavailable until a member who has them is online"
        empty={
          <>
            <span className="text-2xl font-semibold">
              Welcome to #<Masked text={channel.name} own={own} />
            </span>
            <span className="text-sm">
              This is the start of the channel. Messages are stored on members&apos; devices.
            </span>
          </>
        }
        dataAttr={{ 'data-p2p-channel-pane': '' }}
      />
    </ChannelCanContext.Provider>
  )
}

// Invites from contacts, for the P2P home.
function ServerInviteRowsBody() {
  const identity = useP2pApp()!
  const { p2pServer } = identity

  const invites = useP2p(s => s.serverInvites)
  const contacts = useP2p(s => s.contacts)
  if (!invites.length) return null
  return (
    <Stack as="section" aria-label="P2P server invites" gap="none">
      <Surface pad="md" inset="bar" tone="plain" radius="none">
        <p className="text-xs font-medium tracking-wide text-on-surface-variant uppercase">
          P2P server invites ({invites.length})
        </p>
      </Surface>
      <Stack as="ul" gap="sm">
        {invites.map(i => {
          const c = contacts.find(x => x.ik === i.from)
          return (
            <li
              key={i.room}
              data-p2p-server-invite={i.name}
              className="rounded-2xl border border-dashed border-tertiary bg-surface-container"
            >
              <Surface pad="md" tone="plain" radius="none">
                <Row gap="md">
                  <span className="flex size-10 shrink-0 items-center justify-center rounded-xl border-2 border-dashed border-tertiary font-semibold">
                    <P2pServerGlyph pic={i.about.pic} animate>
                      <ServerIcon
                        seed={i.room}
                        name={i.name}
                        kind={i.about.icon}
                        color={hex(i.color)}
                      />
                    </P2pServerGlyph>
                  </span>
                  <div className="min-w-0 flex-1">
                    <Name as="p" of={roomName(i.name)} look="truncate text-sm font-medium" />
                    <AboutLine text={i.about.text} oneLine />
                    <p className="truncate text-xs text-on-surface-variant">
                      From {c ? <Name of={p2pName(displayName(c))} /> : 'a contact'}. Someone in it
                      must be online to let you in.
                    </p>
                  </div>
                  <Button onClick={() => void p2pServer.declineInvite(i.room)}>Decline</Button>
                  <Button onClick={() => void p2pServer.acceptInvite(i.room)} variant="filled">
                    Join
                  </Button>
                </Row>
              </Surface>
            </li>
          )
        })}
      </Stack>
    </Stack>
  )
}

export const P2pFolderEntry = withP2pIdentity(P2pFolderEntryBody)
export const P2pJoinTile = withP2pIdentity(P2pJoinTileBody)
export const P2pServerRail = withP2pIdentity(P2pServerRailBody)
export const P2pServerSidebar = withP2pIdentity(P2pServerSidebarBody)
export const P2pMemberList = withP2pIdentity(P2pMemberListBody)
export const P2pChannelPane = withP2pIdentity(P2pChannelPaneBody)
export const ServerInviteRows = withP2pIdentity(ServerInviteRowsBody)
