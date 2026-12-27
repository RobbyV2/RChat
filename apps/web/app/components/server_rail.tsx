'use client'
import { tileLook } from '../lib/controls'
import { Name } from './name'
import { useNameLabel, useNameLabels } from './name'
import {
  accountLabel,
  instanceAddress,
  instanceName,
  labelWith,
  p2pName,
  serverCalled,
  serverName,
  type Label,
} from '../lib/names'
import { useAddingAllowed } from './add_instance'
import { Globe } from 'lucide-react'
import { useHostedVoice, useVoiceLists } from './rail_voice_badge'
import { P2pProvider, useP2pApp, useP2p } from '../lib/client/p2p_react'

import type { CSSProperties } from 'react'
import { logoutForLogin } from '../login/account_login'
import { useRouter } from 'next/navigation'
import {
  Eye,
  House,
  LayoutGrid,
  LogOut,
  MessageCircle,
  Newspaper,
  Play,
  Plus,
  Settings,
  Shield,
} from 'lucide-react'
import {
  previewServer,
  type RailServer,
  railServers,
  scopeMuted,
  serverPingCount,
  serverUnread,
  useStore,
} from '../lib/store'
import { AccountProvider, useAccount, useLiveSessions } from '../lib/client/react'
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { ownInstance } from '../lib/instances'
import { client } from '../lib/client/client'
import { feedAvailable, selectedHomePage } from '../lib/feed_navigation'
import { canOpenLetters, openLetters, useLettersUnread } from '../lib/letters/navigation'
import { railBlocks } from '../lib/client/rail_blocks'
import {
  createSwitcherSource,
  signOutSwitcherAccount,
  type SwitcherRow,
} from '../lib/client/switcher_rows'
import { switchActor, switcherSession } from '../lib/client/switch_actor'
import { ActorAvatar } from './account_tag'
import type { AccountSession } from '../lib/client/session'
import type { P2pApp } from '../lib/p2p/app/runtime'
import { railActivity } from '../lib/client/rail_activity'
import type { RChatState } from '../lib/store_types'
import { openActionMenu } from '../lib/actions/menu'
import { folderKey, railItems, serverKey, type Folder } from '../lib/nav_layout'
import { folderStyle } from '../lib/folder_colors'
import type { DropTarget } from '../lib/drag'
import type { ServerDetail } from '../lib/types'
import { iconKind } from '../lib/server_about'
import { serverIconColor, serverIconImage, serverIconKind, unreadMentions } from '../lib/selectors'
import { unreadTarget } from '../lib/unread_edges'
import { UnreadEdges } from './unread_edges'
import { ServerIcon } from './server_about'
import { PictureOver } from './avatar_picture'
import { useAccountAnimation, useAccountPicture, useAvatarView, usePlays } from '../lib/avatar_view'
import { longPress } from './context_menu'
import { useDrawerClose } from './drawer'
import { dragScope } from './drag'
import { InstallButton } from './pwa_register'
import { AccountSwitcherTile } from './account_switcher'
import { useFunCommands } from './fx/fx_shell'
import { ThemeToggle } from './status_clock'
import { PaletteButton } from './palette'
import { IconButton, Tile, RailToggle } from './controls'
import { Stack, Surface, Inset } from './layout'
import { Sentinel, useOwnServer } from './ui'
import { ServerRailSkeleton } from './skeletons'
import { RailPingBadge, pingLabel } from './ping_badge'
import {
  LettersTile,
  RailFolder,
  RailMini,
  RailTile,
  UnreadDot,
  dropOnRail,
  folderLabel,
} from './rail_tile'
import { P2pRailTile } from './p2p/p2p_home'
import { RoomVisitTiles } from './visit/room_tiles'
import { RemoteRail } from './remote/servers'
import { P2pJoinTile, P2pServerRail } from './p2p/p2p_server_view'

const NO_DETAILS: Record<string, ServerDetail> = {}
const SERVER = serverKey('')
const FOLDER = folderKey('')

const dropServer = (s: RChatState, name: string, target: DropTarget) =>
  dropOnRail(
    target,
    { folder: FOLDER, server: SERVER, zone: FOLDER },
    {
      addToFolder: folder => s.addToFolder(name, folder),
      merge: other => s.mergeServers(name, other),
      moveIntoFolder: (folder, index) => s.moveIntoFolder(name, folder, index),
      move: index => s.moveServer(name, index),
    }
  )

// The CSS pixels a server picture is asked for: the 128 pixel file fills every tile.
const SERVER_PICTURE_PX = 64

// A hosted server's icon, with its uploaded picture over it. `look` is the server as an invite
// or search shows it; without it the icon follows this account's server list.
export function ServerGlyph({
  name,
  displayName,
  look,
  framed = false,
  animate = false,
}: {
  name: string
  displayName: string
  look?: { icon_kind?: string | null; icon_image?: string | null; banner_color?: string | null }
  framed?: boolean
  // Plays an animated picture without a pointer over it: the open server's about, an invite.
  animate?: boolean
}) {
  const own = useOwnServer(name)
  const kind = useStore(s => (look ? iconKind(look.icon_kind) : serverIconKind(s, name)))
  const color = useStore(s => (look ? (look.banner_color ?? null) : serverIconColor(s, name)))
  const image = useStore(s => (look ? (look.icon_image ?? null) : serverIconImage(s, name)))
  const view = useAvatarView()
  const picture = useAccountPicture(image, SERVER_PICTURE_PX, view)
  const animation = useAccountAnimation(image, SERVER_PICTURE_PX, view)
  const box = useRef<HTMLSpanElement>(null)
  const plays = usePlays(box, animation !== null, animate)
  return name === 'rchat' ? (
    <Surface pad="2xs" tone="plain" radius="none" place="h-full w-full">
      <img
        src="/rchat_r.png"
        alt="RChat"
        draggable={false}
        className="h-full w-full object-contain"
      />
    </Surface>
  ) : (
    <PictureOver src={picture} moving={plays ? animation : null} boxRef={box} size="fill">
      <ServerIcon
        seed={name}
        name={displayName}
        kind={kind}
        color={color}
        own={own}
        framed={framed}
      />
    </PictureOver>
  )
}

function ServerTile({
  server: { name, display_name, creator },
  folder,
  at,
}: {
  server: RailServer
  folder: string | null
  at: number
}) {
  const account = useAccount()
  const me = useStore(s => s.me)
  const p2pOpen = useP2p(s => s.home || s.server !== null)
  const active = useStore(s => s.view?.kind === 'channel' && s.view.server === name) && !p2pOpen
  const unread = useStore(s => serverUnread(s, name))
  const mentioned = useStore(s => unreadMentions(s).servers.has(name))
  const pings = useStore(s => serverPingCount(s, name))
  const voice = useHostedVoice([name])
  const openServer = useStore(s => s.openServer)
  const muted = useStore(s => scopeMuted(s, { kind: 'server', name }))
  const mine = me !== null && creator === me.username
  const shown = useNameLabel(serverName({ name, display_name }, mine))
  const parent = folder === null ? null : folderKey(folder)
  return (
    <RailTile
      active={active}
      called={shown}
      creator={mine}
      muted={muted}
      unread={unread}
      mentioned={mentioned}
      pings={pings}
      voice={voice}
      scope={{ kind: 'server', name }}
      inFolder={folder !== null}
      onClick={() => {
        if (client.shown() !== account) client.show(account)
        account.identities.viewed()?.p2p.closeHome()
        void openServer(name)
      }}
      press={longPress(
        (x, y) => openActionMenu(x, y, { kind: 'server', server: name, folder, at }, {}, account),
        {
          group: 'rail',
          key: serverKey(name),
          // P2P servers have zones of their own.
          zones: zone => zone !== 'p2p' && !zone.startsWith('p2p:'),
          onto: key => key !== parent,
          onDrop: target => dropServer(account.store.getState(), name, target),
        }
      )}
    >
      <ServerGlyph name={name} displayName={display_name} framed={active} />
    </RailTile>
  )
}

// The previewed server (open without joining). It shows only while open and is never saved to
// the layout. A dashed, dimmed tile with an eye badge marks it.
function PreviewTile() {
  const account = useAccount()
  const name = useStore(previewServer)
  const display = useStore(s => (name ? (s.servers[name]?.display_name ?? name) : ''))
  const openServer = useStore(s => s.openServer)
  const shown = useNameLabel(serverCalled(display, useOwnServer(name)), 'a server')
  if (!name) return null
  const label = labelWith`Previewing ${shown}`
  return (
    <Tile
      data-preview-tile={name}
      aria-current="page"
      onClick={() => {
        if (client.shown() !== account) client.show(account)
        account.identities.viewed()?.p2p.closeHome()
        void openServer(name)
      }}
      {...longPress((x, y) =>
        openActionMenu(x, y, { kind: 'server', server: name, folder: null, at: -1 }, {}, account)
      )}
      tone="preview"
      label={label}
    >
      <span className="flex h-full w-full items-center justify-center rounded-inherit opacity-60">
        <ServerGlyph name={name} displayName={display} />
      </span>
      <span
        aria-hidden
        className="absolute -right-1.5 -bottom-1.5 flex size-5 items-center justify-center rounded-full border-2 border-rail-cut bg-primary text-on-primary"
      >
        <Eye size={11} strokeWidth={2.5} />
      </span>
    </Tile>
  )
}

function MiniIcon({ server: { name, display_name } }: { server: RailServer }) {
  const p2pOpen = useP2p(s => s.home || s.server !== null)
  const active = useStore(s => s.view?.kind === 'channel' && s.view.server === name) && !p2pOpen
  return (
    <RailMini active={active}>
      {name === 'rchat' ? (
        <img src="/rchat_r.png" alt="" draggable={false} className="h-full w-full object-contain" />
      ) : (
        <ServerGlyph name={name} displayName={display_name} framed={active} />
      )}
    </RailMini>
  )
}

export function FolderEntry({
  folder,
  servers,
  at,
}: {
  folder: Folder
  servers: RailServer[]
  at: number
}) {
  const account = useAccount()
  const toggleFolder = useStore(s => s.toggleFolder)
  const moveFolder = useStore(s => s.moveFolder)
  const unread = useStore(s => !folder.open && servers.some(x => serverUnread(s, x.name)))
  const mentioned = useStore(
    s => !folder.open && servers.some(x => unreadMentions(s).servers.has(x.name))
  )
  const pings = useStore(s =>
    folder.open ? 0 : servers.reduce((n, x) => n + serverPingCount(s, x.name), 0)
  )
  const voice = useHostedVoice(folder.open ? [] : servers.map(x => x.name))
  const key = folderKey(folder.id)
  const say = useNameLabels()
  const theme = useStore(s => s.theme)
  return (
    <RailFolder
      folder={folder}
      label={folderLabel(
        folder,
        servers.map(x => serverName(x)),
        say
      )}
      style={folderStyle(folder.color, theme) as CSSProperties | undefined}
      unread={unread}
      mentioned={mentioned}
      pings={pings}
      voice={voice}
      zone={key}
      onToggle={() => toggleFolder(folder.id)}
      press={longPress(
        (x, y) =>
          openActionMenu(
            x,
            y,
            {
              kind: 'folder',
              folder: { ...folder, servers: servers.map(x => x.name) },
            },
            {},
            account
          ),
        {
          group: 'rail',
          key,
          zones: zone => zone === 'servers',
          onDrop: ({ index }) => moveFolder(folder.id, index),
        }
      )}
      minis={servers.slice(0, 4).map(s => (
        <MiniIcon key={s.name} server={s} />
      ))}
    >
      {servers.map(s => (
        <ServerTile key={s.name} server={s} folder={folder.id} at={at} />
      ))}
    </RailFolder>
  )
}

// Direct messages: the badge counts the instance's DM and friend pings and the P2P
// conversations' pings, the dot an unread DM in either.
function DmTile({
  active,
  pings,
  unread,
  mentioned,
}: {
  active: boolean
  pings: number
  unread: boolean
  mentioned: boolean
}) {
  const account = useAccount()
  const openLastDm = useStore(s => s.openLastDm)
  return (
    <Tile
      data-rail="dms"
      data-unread-target={unreadTarget(unread, mentioned)}
      onClick={openLastDm}
      {...longPress((x, y) => openActionMenu(x, y, { kind: 'home' }, {}, account))}
      tone={active ? 'active' : 'idle'}
      label="Direct messages"
      tooltip={pings ? labelWith`Direct messages, ${pingLabel(pings)}` : 'Direct messages'}
    >
      <MessageCircle size={22} />
      {pings > 0 ? <RailPingBadge count={pings} /> : unread && <UnreadDot />}
    </Tile>
  )
}

function ResumeAccount({ row }: { row: SwitcherRow }) {
  const say = useNameLabels()
  const label = say.line(
    'Show paused account',
    () =>
      labelWith`Show ${say(accountLabel(row.display))} on ${say(instanceAddress(new URL(row.origin).host))}`
  )
  return (
    <Tile onClick={() => void switchActor(row, client.shown())} label={label}>
      <Play size={18} />
    </Tile>
  )
}

export function AccountServers({ row }: { row?: SwitcherRow }) {
  const me = useStore(s => s.me)
  const bootError = useStore(s => s.bootError)
  const saved = useStore(s => s.layout.servers)
  const guest = useStore(s => s.guest)
  const guestServers = useStore(s => s.guestServers)
  const guestNames = useStore(s => s.guestNames)
  const servers = useStore(s => (s.me ? NO_DETAILS : s.servers))
  const serversMore = useStore(s => s.serversMore)
  const loadMoreServers = useStore(s => s.loadMoreServers)
  useVoiceLists()
  if (row?.username && !me)
    return row.status === 'Connecting' && !bootError ? (
      <ServerRailSkeleton seed={row.origin + ':' + row.username} />
    ) : (
      <ResumeAccount row={row} />
    )
  const items = railItems(
    railServers({ me, guest, guestServers, guestNames, servers }),
    x => x.name,
    saved
  )

  return (
    <Stack ref={dragScope} gap="sm" align="center" place="shrink-0">
      {me && <PreviewTile />}
      <Stack
        data-rail="servers"
        data-drop-zone="servers"
        data-drop-label="Remove from folder"
        gap="sm"
        align="center"
        place="shrink-0"
      >
        {items.map((item, at) =>
          item.kind === 'server' ? (
            <ServerTile key={item.key} server={item.server} folder={null} at={at} />
          ) : (
            <FolderEntry key={item.key} folder={item.folder} servers={item.servers} at={at} />
          )
        )}
      </Stack>
      {me && serversMore && <Sentinel key={me.servers.length} onVisible={loadMoreServers} />}
      {me && <RemoteRail />}
    </Stack>
  )
}
type PeerBlock = { account: AccountSession; app: P2pApp; label: string }
function selectPeer({ account, app }: PeerBlock) {
  if (client.shown() !== account) client.show(account)
  if (account.identities.viewed() !== app) account.identities.show(app)
}
function PeerBlockView({ peer, children }: { peer: PeerBlock; children: React.ReactNode }) {
  return (
    <AccountProvider session={peer.account}>
      <P2pProvider identity={peer.app}>
        <Stack
          ref={dragScope}
          gap="sm"
          align="center"
          place="shrink-0"
          onClickCapture={e => {
            if (!(e.target as HTMLElement).closest('[data-peer-home]')) selectPeer(peer)
          }}
        >
          {children}
        </Stack>
      </P2pProvider>
    </AccountProvider>
  )
}
export function ServerRail() {
  const canAdd = useAddingAllowed()
  const [source] = useState(createSwitcherSource)
  const rows = useSyncExternalStore(source.subscribe, source.getSnapshot, source.getSnapshot)
  const model = railBlocks(rows.groups, canAdd ? undefined : ownInstance()?.origin)
  const say = useNameLabels()
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set())
  const toggle = (key: string) =>
    setCollapsed(prev => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  const identity = useP2pApp()
  const p2pView = identity?.p2p

  const router = useRouter()
  const me = useStore(s => s.me)
  const view = useStore(s => s.view)
  const goHome = useStore(s => s.goHome)
  const closeDrawer = useDrawerClose()
  const showFeed = useStore(feedAvailable)
  const showLetters = useStore(canOpenLetters)
  const lettersUnread = useLettersUnread()
  const fun = useFunCommands()
  const openDialog = useStore(s => s.openDialog)
  const openAdmin = useStore(s => s.openAdmin)
  const loginAccount = useAccount()
  const live = useLiveSessions()
  const accounts = useMemo(() => {
    const ordered = model.blocks.flatMap(g => g.accounts.flatMap(r => switcherSession(r) ?? []))
    return model.accountCount || (!canAdd && !loginAccount.conn.isDefault)
      ? ordered
      : [loginAccount]
  }, [rows, live, loginAccount, canAdd])
  const activity = useMemo(
    () =>
      railActivity(
        accounts,
        account =>
          collapsed.has(account.conn.origin) ||
          collapsed.has(
            JSON.stringify([
              account.conn.origin,
              account.store.getState().me?.username ?? account.credentialTarget,
            ])
          )
      ),
    [accounts, collapsed]
  )
  const activityRows = useSyncExternalStore(
    activity.subscribe,
    activity.snapshot,
    activity.snapshot
  )
  const peerTiles: { key: string; label: Label; live?: PeerBlock; row?: SwitcherRow }[] = []
  const peers: PeerBlock[] = []
  for (const group of model.blocks) {
    for (const parent of group.accounts) {
      if (!parent.username) continue
      const owner = switcherSession(parent)
      const activity = activityRows.find(a => a.account === owner)
      if (activity && !activity.p2pAvailable) continue
      const running = new Map(activity?.peers.map(p => [p.app.localId, p]))
      const saved = group.peers.filter(row => row.username === parent.username)
      const locals = new Set([...saved.map(row => row.local!), ...running.keys()])
      for (const local of locals) {
        const row = saved.find(r => r.local === local)
        const app = running.get(local)
        const label = say.line(
          'P2P identity',
          () =>
            labelWith`${say(p2pName(app?.name || row?.display || local, true))}, P2P as ${say(accountLabel(parent.username ?? ''))} on ${say(instanceName(group.name))}`
        )
        const live = owner && app ? { account: owner, app: app.app, label } : undefined
        if (live) peers.push(live)
        peerTiles.push({
          key: JSON.stringify([group.origin, parent.username, local]),
          label,
          live,
          row,
        })
      }
    }
  }
  const joined = peers.filter(p => p.app.useP2p.getState().enabled)
  const groupedPeers =
    peerTiles.length > 1 ||
    peerTiles.some(p => !p.live) ||
    model.accountCount > 1 ||
    !accounts.includes(loginAccount)
  const scroller = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const rail = scroller.current
    if (
      !rail ||
      !window.matchMedia('(max-width: 767px)').matches ||
      (!model.instanceHeaders && model.accountCount < 2)
    )
      return
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) {
        const block = rail.querySelector<HTMLElement>('[data-shown-block="true"]')
        if (block)
          rail.scrollTop += block.getBoundingClientRect().top - rail.getBoundingClientRect().top
      }
    })
    observer.observe(rail)
    return () => observer.disconnect()
  }, [loginAccount, model.accountCount, model.instanceHeaders])
  const p2pHome = useP2p(s => s.home || s.server !== null)
  const p2pBeside = useP2p(s => s.home && s.dmList)
  // Set only while the instance has P2P on for this account.
  const p2pOn = useP2p(s => s.account !== null)
  const p2pEnabled = useP2p(s => s.enabled)
  const homePage = useStore(selectedHomePage)
  const current = p2pHome ? null : homePage
  const atHome = current === 'home'
  const atFeed = current === 'feed'
  const atBrowser = current === 'servers'

  return (
    <nav
      data-server-rail
      className="vt-desktop flex h-full w-18 shrink-0 flex-col bg-surface-container-lowest"
    >
      <Surface
        data-rail="instance"
        pad="sm"
        gap="xs"
        align="center"
        tone="plain"
        radius="none"
        place="shrink-0"
      >
        <AccountSwitcherTile />
        <div className="h-px w-8 bg-outline-variant" />
      </Surface>
      <UnreadEdges fill rail>
        <div
          ref={scroller}
          onClickCapture={e => {
            // Opening a DM, server or folder leaves the P2P home.
            const t = e.target as HTMLElement
            if (
              t.closest('button') &&
              !t.closest('[data-p2p-tile],[data-peer-section],[data-account-section]')
            )
              p2pView?.closeHome()
          }}
          data-rail-scroll
          className="min-h-0 flex-1 overflow-y-auto"
        >
          <Stack gap="sm" align="center">
            <Tile
              aria-current={atHome ? 'page' : undefined}
              data-home-button
              data-rail="home"
              onClick={() => {
                closeDrawer()
                goHome()
                fun?.logoClick()
              }}
              tone={atHome ? 'active' : 'idle'}
              label="Home"
            >
              <House size={22} />
            </Tile>
            {showLetters && (
              <LettersTile
                active={current === 'letters'}
                unread={lettersUnread}
                onClick={() => {
                  closeDrawer()
                  openLetters(loginAccount)
                }}
              />
            )}
            {showFeed && (
              <Tile
                aria-current={atFeed ? 'page' : undefined}
                data-rail="feed"
                tone={atFeed ? 'active' : 'idle'}
                label="Feed"
                onClick={() => {
                  closeDrawer()
                  goHome('feed')
                }}
              >
                <Newspaper size={22} />
              </Tile>
            )}
            {me && (
              <Tile
                aria-current={atBrowser ? 'page' : undefined}
                data-rail="server-browser"
                tone={atBrowser ? 'active' : 'idle'}
                label="Browse servers"
                onClick={() => {
                  closeDrawer()
                  goHome('servers')
                }}
              >
                <LayoutGrid size={22} />
              </Tile>
            )}
            {me && (
              <DmTile
                pings={activityRows.reduce((sum, row) => sum + row.pings, 0)}
                unread={activityRows.some(row => row.unread)}
                mentioned={activityRows.some(row => row.mentioned)}
                active={view?.kind === 'dm' && (!p2pHome || p2pBeside)}
              />
            )}
            <Tile
              data-rail="add-server"
              onClick={() => openDialog({ kind: 'add_server' })}
              tone="add"
              label="Add a server"
            >
              <Plus size={22} />
            </Tile>
            {canAdd && (
              <Tile onClick={() => openDialog({ kind: 'add_instance' })} label="Add an instance">
                <Globe size={22} />
              </Tile>
            )}
            {(groupedPeers ? peerTiles.length > 0 : p2pOn) && (
              <div
                data-rail="p2p"
                className="shrink-0 rounded-group border-2 border-dashed border-tertiary/70"
              >
                <Surface pad="2xs" gap="sm" align="center" tone="plain" radius="group">
                  {groupedPeers ? (
                    <>
                      {peerTiles.map(({ key, live, row, label }) =>
                        live ? (
                          <PeerBlockView key={key} peer={live}>
                            <P2pRailTile actorLabel={label} />
                          </PeerBlockView>
                        ) : (
                          row && (
                            <Tile
                              key={key}
                              data-p2p-tile
                              data-peer-home
                              onClick={() => void switchActor(row, client.shown())}
                              label={label}
                              tooltip={labelWith`${label} (paused)`}
                              pressed={false}
                            >
                              <ActorAvatar row={row} size={28} />
                              {row.badge > 0 && <RailPingBadge count={row.badge} />}
                            </Tile>
                          )
                        )
                      )}
                      {joined.length === 1 && (
                        <PeerBlockView peer={joined[0]}>
                          <P2pJoinTile />
                        </PeerBlockView>
                      )}
                      {joined.length > 1 && (
                        <label
                          data-p2p-tile
                          data-p2p-join
                          title="Create or join a P2P server"
                          className={`flex ${tileLook('idle')}`}
                        >
                          <Plus size={22} />
                          <select
                            aria-label="Create or join a P2P server as"
                            value=""
                            className="absolute inset-0 cursor-pointer opacity-0"
                            onChange={e => {
                              const peer = joined.find(
                                p => p.account.renderKey + ':' + p.app.localId === e.target.value
                              )
                              if (peer) {
                                selectPeer(peer)
                                peer.app.p2p.openDialog({ kind: 'server_new' })
                              }
                            }}
                          >
                            <option value="" disabled>
                              As
                            </option>
                            {joined.map(peer => (
                              <option
                                key={peer.account.renderKey + ':' + peer.app.localId}
                                value={peer.account.renderKey + ':' + peer.app.localId}
                              >
                                {peer.label}
                              </option>
                            ))}
                          </select>
                        </label>
                      )}
                    </>
                  ) : (
                    <>
                      <P2pRailTile />
                      {p2pEnabled && <P2pJoinTile />}
                    </>
                  )}
                </Surface>
              </div>
            )}
            <RoomVisitTiles />
            <div className="h-px w-8 shrink-0 bg-outline-variant" />
            {model.accountCount > 1 || model.instanceHeaders ? (
              model.blocks.map(group => (
                <Stack key={group.origin} gap="sm" align="center" place="shrink-0">
                  {model.instanceHeaders && (
                    <RailToggle
                      data-unread-target={
                        collapsed.has(group.origin)
                          ? unreadTarget(
                              activityRows.some(
                                a => a.account.conn.origin === group.origin && !!a.serverTarget
                              ),
                              activityRows.some(
                                a =>
                                  a.account.conn.origin === group.origin &&
                                  a.serverTarget === 'mention'
                              )
                            )
                          : undefined
                      }
                      onClick={() => toggle(group.origin)}
                      open={!collapsed.has(group.origin)}
                      tooltip={say.line(
                        'Instance',
                        () =>
                          labelWith`${say(instanceName(group.name))} (${say(instanceAddress(group.host))})`
                      )}
                    >
                      <Name of={instanceName(group.name.slice(0, 1))} />
                      {collapsed.has(group.origin) && group.pings > 0 && (
                        <RailPingBadge count={group.pings} />
                      )}
                    </RailToggle>
                  )}
                  {!collapsed.has(group.origin) &&
                    group.accounts.map(row => {
                      const account = switcherSession(row)
                      const key = JSON.stringify([row.origin, row.username])
                      return (
                        <div
                          key={key}
                          data-account-section
                          data-shown-block={account === loginAccount}
                          className={`shrink-0${account === loginAccount ? ' border-l-3 border-primary' : ''}`}
                        >
                          <Stack gap="sm" align="center">
                            {group.accounts.length > 1 && (
                              <RailToggle
                                data-unread-target={
                                  collapsed.has(key)
                                    ? activityRows.find(a => a.account === account)?.serverTarget
                                    : undefined
                                }
                                onClick={() => toggle(key)}
                                {...longPress((x, y) =>
                                  openActionMenu(
                                    x,
                                    y,
                                    {
                                      kind: 'rail_account',
                                      origin: row.origin,
                                      username: row.username,
                                    },
                                    {},
                                    account &&
                                      (account.store.getState().me ||
                                        account.store.getState().guest)
                                      ? account
                                      : loginAccount
                                  )
                                )}
                                chip={false}
                                open={!collapsed.has(key)}
                                tooltip={say.line(
                                  'Account',
                                  () =>
                                    labelWith`${say(accountLabel(row.username ?? 'Guest'))} on ${say(instanceName(group.name))}`
                                )}
                              >
                                <ActorAvatar row={row} size={28} />
                                {row.badge > 0 && <RailPingBadge count={row.badge} />}
                              </RailToggle>
                            )}
                            {!collapsed.has(key) &&
                              (account ? (
                                <AccountProvider session={account}>
                                  <AccountServers row={row} />
                                </AccountProvider>
                              ) : (
                                <ResumeAccount row={row} />
                              ))}
                          </Stack>
                        </div>
                      )
                    })}
                </Stack>
              ))
            ) : accounts[0] ? (
              <AccountProvider session={accounts[0]}>
                <AccountServers row={model.blocks[0]?.accounts[0]} />
              </AccountProvider>
            ) : model.blocks[0]?.accounts[0] ? (
              <ResumeAccount row={model.blocks[0].accounts[0]} />
            ) : null}
            {groupedPeers
              ? peers.map(peer => (
                  <PeerBlockView key={peer.account.renderKey + ':' + peer.app.localId} peer={peer}>
                    <P2pServerRail actorLabel={peers.length > 1 ? peer.label : undefined} />
                  </PeerBlockView>
                ))
              : p2pOn && (
                  <Stack ref={dragScope} gap="sm" align="center" place="shrink-0">
                    <P2pServerRail />
                  </Stack>
                )}
          </Stack>
        </div>
      </UnreadEdges>
      <Inset pad="sm" border="top" safe place="shrink-0">
        <Stack gap="sm" align="center">
          <PaletteButton rail />
          <ThemeToggle />
          <InstallButton compact />
          <IconButton
            icon={Settings}
            label="Settings"
            size="lg"
            onClick={() => openDialog({ kind: 'settings' })}
          />
          {me?.is_site_admin && (
            <IconButton
              icon={Shield}
              label="Site administration"
              size="lg"
              onClick={() => openAdmin()}
            />
          )}
          <IconButton
            icon={LogOut}
            size="lg"
            tone="danger"
            label={
              me
                ? model.accountCount > 1
                  ? say.line(
                      'Log out',
                      () =>
                        labelWith`Log out of ${say(accountLabel(me.username))} on ${say(instanceName(loginAccount.conn.name))}`
                    )
                  : 'Log out'
                : 'Exit guest mode'
            }
            onClick={() => {
              if (model.accountCount > 1) {
                signOutSwitcherAccount(loginAccount.conn.origin, me?.username ?? null)
                return
              }
              logoutForLogin(loginAccount)
              router.replace('/login')
            }}
          />
        </Stack>
      </Inset>
    </nav>
  )
}
