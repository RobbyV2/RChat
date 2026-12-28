'use client'
import { mobileOs } from '../lib/platform/desktop'

import { authorizationHandle, logoutHandle } from '../lib/identity/authorization'
import { ConsentPage } from '../components/oauth/consent'
import { LogoutPage } from '../components/oauth/logout'
import { confirmationHint } from '../lib/provider_confirmation'
import { watchPagePolicy } from '../lib/client/hosted_policy'
import { useP2pApp, useP2p } from '../lib/client/p2p_react'

import {
  Activity,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent,
} from 'react'
import { useRouter } from 'next/navigation'
import { railServers, useStore } from '../lib/store'
import { useCallClaim, AccountProvider, useAccount, useLiveSessions } from '../lib/client/react'
import { client } from '../lib/client/client'
import { accountHistoryState, selectPageAccount, routeOwnerFor } from '../lib/client/account_paths'
import { awaitingInstance, clientOnly } from '../lib/instances'
import { accountPath, parseAccountPath, viewKey } from '../lib/view'
import {
  loginHref,
  logoutForLogin,
  SignedOutAccount,
  UnavailableAccount,
} from '../login/account_login'
import type { AccountSession } from '../lib/client/session'
import type { RChatState } from '../lib/store_types'
import { historyKey } from '../lib/openapi'
import { desktopInfo, focusWindow, notifications } from '../lib/platform'
import { useGuestPostingCheck } from '../components/use_guest_posting_check'
import { pollAccountCounts, startAccountCounts } from '../lib/client/account_counts'
import { startApp, watchDevicePreferences } from '../lib/start'
import { answerAppRequests, takeAppRequest } from '../lib/app_requests'
import { shareLoginHref } from '../lib/client/share_target'
import { ContextMenu } from '../components/context_menu'
import { MediaLightbox } from '../components/media_lightbox'
import { ReactionPickerHost } from '../components/reactions'
import { ProfileCard } from '../components/profile_card'
import { ProfilePostDialog, PublicPostPage } from '../components/profile_posts'
import { ProfileLinkPage } from '../components/profile_posts/linked_profile'
import { ServerRail } from '../components/server_rail'
import { ChannelSidebar } from '../components/channel_sidebar'
import { MessagePane } from '../components/message_pane'
import { HomePage } from '../components/home'
import { ServerDialogs } from '../components/server_dialogs'
import { FolderDialog } from '../components/folder_dialog'
import { SeparatorDialog } from '../components/category_dialog'
import { HeldReminderRunner } from '../components/reminders'
import { SealEarlierDialog } from '../components/server_storage'
import { E2eeDialogs } from '../components/e2ee/approve_device'
import MemberSidebar from '../components/member_sidebar'
import { startAccountPolicy } from '../lib/account_policy'
import { AdminHost, AdminDialogHost } from '../components/admin/admin_host'
import { RoomVisitHost } from '../components/visit/room_visit'
import { HostedLeaderboard } from '../components/leaderboard'
import ServerSettings, { ConfirmDialog } from '../components/server_settings'
import AuditLogDialog from '../components/audit_log'
import WebhooksDialog from '../components/webhooks_dialog'
import PermsDialog from '../components/perm_dialog'
import { HostedChannelFeatures } from '../components/features_section'
import MemberNotesHost from '../components/member_notes'
import TimeoutDialog from '../components/timeout_dialog'
import ServerProfileDialog from '../components/server_profile_dialog'
import { HostedInviteDialog } from '../components/invite_dialog'
import BanDialog from '../components/ban_dialog'
import ReportDialog from '../components/report_dialog'
import ReportsPanel from '../components/reports_panel'
import ExternalLinkDialog from '../components/external_link_dialog'
import { AppPreview } from '../components/app_preview'
import { ViewingPrompt } from '../components/viewing_prompt'
import { RelayPrompt } from '../components/relay_settings'
import SettingsMenu from '../components/settings_menu'
import { TabTitle } from '../components/tab_title'
import ThreadPanel from '../components/forum/hosted_thread'
import SearchPanel from '../components/search_panel'
import FriendsPanel, { AddFriendsDialog } from '../components/friends'
import { InboxHost, InboxPanel, useTotalInboxCount } from '../components/inbox'
import {
  holdComposerLayout,
  PhoneNavigation,
  PhoneYou,
  usePhonePage,
} from '../components/phone_navigation'
import { PaletteHost } from '../components/palette'
import { FxApp } from '../components/fx/fx_app'
import { MotionHost } from '../components/motion_host'
import { usePaletteUi } from '../lib/palette_store'
import { PollVotersDialog } from '../components/poll_card'
import { MissedDialog, ScheduledDialog } from '../components/scheduled'
import { CallBanner, ExpandedCallPane } from '../components/voice_grid'
import { CallSounds } from '../components/call_sounds'
import { AnnouncementBanner } from '../components/announcements'
import { TrustChip } from '../components/trust/status_chip'
import { SlowCheckDialog } from '../components/trust/slow_confirm'
import { BootProxyNote } from '../components/trust/proxy_banner'
import { SkipLink } from '../components/skip_link'
import { useRailKeys, useShortcutsKey } from '../components/channel_keys'
import { railEntries } from '../lib/nav_layout'
import { useAppKeys } from '../components/app_keys'
import { useAccountKeys } from '../components/account_keys'
import { useHistoryKeys } from '../components/history_keys'
import { useCaptureWatch } from '../components/capture_watch'
import { Banners } from '../components/banners'
import { OfflineColdStart } from '../components/offline_cold_start'
import { DrawerClose, useDrawerSwipe } from '../components/drawer'
import { usePhoneBack } from '../components/mobile_bridge'
import { InvitePage } from '../components/invite_card'
import { ConfigLinkPage } from '../components/config_sync'
import { SetupGate } from '../components/guided_setup'
import { setupRequired } from '../lib/identity/protections'
import { OnboardingTour } from '../components/onboarding/tour'
import { Drawer } from '../components/ui'
import type { DrawerSide } from '../lib/drawer_drag'
import { useMedia } from '../lib/use_media'
import { Stack, Surface } from '../components/layout'
import { ResizeSplit } from '../components/layout/resize_split'
import { PANE_BOUNDS, paneVars, paneWidth, type Pane } from '../lib/pane_widths'
import { usePaneWidths } from '../lib/pane_widths_store'
import { P2pDialogs, P2pHome } from '../components/p2p/p2p_home'
import { P2pDmPane } from '../components/p2p/p2p_dm_pane'
import { P2pChannelPane, P2pMemberList, P2pServerSidebar } from '../components/p2p/p2p_server_view'
import { P2pThreadPanel } from '../components/p2p/p2p_thread'
import { P2pSearchPanel } from '../components/p2p/p2p_search'
import { VoiceKeys } from '../components/voice_input'
import { callAct } from '../lib/voice_actions'

function markEntry(account: AccountSession) {
  if (!client.ownsHistoryEntry(account)) return
  const previous = window.history.state
  const marked = accountHistoryState(account, previous)
  // Next strips the trailing slash from links whose final segment resembles a filename,
  // including account roots ending in a dotted host. Keep the local route canonical.
  const { pathname, search, hash } = window.location
  const owner = routeOwnerFor(account)
  if (owner && !pathname.startsWith('/@')) {
    window.history.replaceState(marked, '', accountPath(pathname + search + hash, owner))
    return
  }
  if (pathname.startsWith('/@') && !pathname.slice(1).includes('/')) {
    window.history.replaceState(marked, '', pathname + '/' + search + hash)
    return
  }
  if (
    marked &&
    typeof marked === 'object' &&
    'acct' in marked &&
    'rchatOrigin' in marked &&
    (marked.acct !== previous?.acct || marked.rchatOrigin !== previous?.rchatOrigin)
  )
    window.history.replaceState(marked, '')
}

function CallKeys() {
  const claim = useCallClaim()
  return <VoiceKeys active={claim !== null} systemCall={claim} act={callAct} />
}

export default function AppShell() {
  const sessions = useLiveSessions()
  const shown = client.shown()
  const pendingNotice = client.noticePending(shown)
  const router = useRouter()
  const started = useRef(new WeakSet<AccountSession>())
  const [route, setRoute] = useState<
    'pending' | 'chat' | 'login' | 'missing' | { handle: string; logout?: boolean }
  >('pending')

  useEffect(watchDevicePreferences, [])

  const start = useCallback(
    (account: AccountSession) => {
      if (started.current.has(account)) return
      started.current.add(account)
      void startApp(() => {
        if (!client.ownsHistoryEntry(account)) return
        const { pathname, search, hash } = window.location
        router.replace(
          shareLoginHref(loginHref(pathname + search + hash, routeOwnerFor(account)), search)
        )
      }, account)
    },
    [router]
  )

  useEffect(() => {
    const select = () => {
      const account = selectPageAccount(window.location.pathname, window.history.state)
      if (!account) {
        setRoute('missing')
        return
      }
      if (awaitingInstance(account.conn)) {
        takeAppRequest()
        setRoute('login')
        router.replace(shareLoginHref('/login/', window.location.search))
        return
      }
      if (clientOnly() && !parseAccountPath(window.location.pathname)?.owner) {
        const path = accountPath(
          window.location.pathname + window.location.search + window.location.hash,
          routeOwnerFor(account)
        )
        window.history.replaceState(accountHistoryState(account, window.history.state), '', path)
      }
      markEntry(account)
      const local = parseAccountPath(window.location.pathname)?.path
      const logout = logoutHandle(local)
      if (logout) {
        setRoute({ handle: logout, logout: true })
        return
      }
      const handle = authorizationHandle(local)
      if (handle) {
        setRoute({ handle })
        return
      }
      if (local === '/login' || local === '/login/') {
        setRoute('login')
        router.replace(loginHref('/', parseAccountPath(window.location.pathname)?.owner))
        return
      }
      setRoute('chat')
      const state = account.store.getState()
      if (started.current.has(account)) {
        void state.syncFromUrl('none')
        return
      }
      start(account)
    }
    let active = true
    let stopNative: (() => void) | undefined
    if (mobileOs()) {
      void import('../lib/platform/mobile_push').then(({ nativePushShell, takeMobileOpen }) => {
        if (!active || !nativePushShell()) return
        const opened = async () => {
          const hash = await takeMobileOpen()
          if (!active || !hash) return
          window.history.replaceState(window.history.state, '', hash)
          window.dispatchEvent(new PopStateEvent('popstate', { state: window.history.state }))
        }
        window.addEventListener('rchat-native-push-open', opened)
        stopNative = () => window.removeEventListener('rchat-native-push-open', opened)
        void opened()
      })
    }
    const stop = watchPagePolicy(() => {
      const hash = window.location.hash
      if (!hash.startsWith('#push-device=')) return select()
      void import('../lib/client/push').then(({ resolvePushLaunch }) => {
        if (!active || hash !== window.location.hash) return
        const launch = resolvePushLaunch(hash)
        if (!launch) {
          window.history.replaceState(window.history.state, '', '/')
          setRoute('missing')
          return
        }
        window.history.replaceState(
          accountHistoryState(launch.owner, window.history.state),
          '',
          launch.path
        )
        select()
      })
    })
    return () => {
      stopNative?.()
      active = false
      stop()
    }
  }, [router, start])

  useEffect(() => {
    if (route !== 'chat' || pendingNotice || !client.canWritePage(shown)) return
    start(shown)
    markEntry(shown)
    if (takeAppRequest() === 'add_instance')
      shown.store.getState().openDialog({ kind: 'add_instance' })
    return shown.store.subscribe((state, before) => {
      if ((state.me !== before.me && state.me) || (state.guest && !before.guest)) markEntry(shown)
    })
  }, [route, shown, start, pendingNotice])

  // The desktop app's docs window asks this window to open Add an instance.
  useEffect(() => {
    if (!desktopInfo()) return
    return answerAppRequests(() => {
      client.shown().store.getState().openDialog({ kind: 'add_instance' })
      void focusWindow()
    })
  }, [])

  const ready = route === 'chat'
  useEffect(() => {
    if (ready) return client.accounts.start(pollAccountCounts)
  }, [ready])

  if (typeof route === 'object')
    return (
      <AccountProvider session={shown}>
        {route.logout ? (
          <LogoutPage key={route.handle} handle={route.handle} />
        ) : (
          <ConsentPage key={route.handle} handle={route.handle} />
        )}
      </AccountProvider>
    )
  if (route === 'missing') return <UnavailableAccount />
  if (route === 'login') return null
  return (
    <AccountProvider session={shown}>
      <FxApp account={shown}>
        {ready ? <RecentChats shown={shown} sessions={sessions} /> : <div>Loading RChat</div>}
        <DeviceBadge />
        <TabTitle />
        <CallKeys />
        <CallBanner />
        <CallSounds />
        <ExpandedCallPane />
        {sessions.map(session => (
          <AccountProvider key={session.renderKey} session={session}>
            <SessionServices />
            <OverlayLayer />
            <RelayPrompt />
          </AccountProvider>
        ))}
        <ShellBanners multiple={sessions.length > 1} />
      </FxApp>
    </AccountProvider>
  )
}

function DeviceBadge() {
  const pings = useTotalInboxCount()
  useEffect(() => {
    notifications().setBadge(pings)
  }, [pings])
  return null
}

function RecentChats({
  shown,
  sessions,
}: {
  shown: AccountSession
  sessions: readonly AccountSession[]
}) {
  const [recent, setRecent] = useState([shown])
  if (recent[0] !== shown)
    setRecent([shown, ...recent.filter(a => a !== shown && sessions.includes(a))].slice(0, 3))
  return recent
    .filter(a => sessions.includes(a))
    .map(account => (
      <Activity key={account.renderKey} mode={account === shown ? 'visible' : 'hidden'}>
        <AccountProvider session={account}>
          <AccountChat />
        </AccountProvider>
      </Activity>
    ))
}

function AccountChat() {
  const account = useAccount()
  const username = useStore(s => s.me?.username)
  const bootError = useStore(s => s.bootError)

  const lastInput = useRef<HTMLElement | null>(null)
  useLayoutEffect(() => {
    if (document.activeElement === document.body && lastInput.current?.isConnected)
      lastInput.current.focus({ preventScroll: true })
  }, [])
  return (
    <div
      className="contents"
      onFocusCapture={event => {
        const target = event.target
        if (
          target instanceof HTMLElement &&
          target.matches('textarea, input, [contenteditable="true"]')
        )
          lastInput.current = target
      }}
    >
      <SetupGate key={username}>
        {bootError && !username ? <OfflineColdStart /> : <Chat />}
        {account === client.shown() && <OnboardingTour key={account.renderKey} />}
      </SetupGate>
    </div>
  )
}

function ShellBanners({ multiple }: { multiple: boolean }) {
  const ready = useStore(s => !!s.me || s.guest)
  return ready || multiple ? <Banners /> : null
}

export function SessionServices() {
  const account = useAccount()
  useEffect(() => {
    const stopPolicy = startAccountPolicy(account)
    const stopCounts = startAccountCounts(account)
    const stopHome = account.home.startSync()
    const ownerOf = (s: RChatState) => s.me?.username ?? (s.guest ? 'guest' : null)
    const reloadHistory = () => account.apiDoc.loadApiHistory(ownerOf(account.store.getState()))
    reloadHistory()
    const stopHistory = account.store.subscribe((s, prev) => {
      if (s.instanceHost !== prev.instanceHost || ownerOf(s) !== ownerOf(prev)) reloadHistory()
    })
    const stopIndex = account.indexer.startIndexSync()
    const reload = (event: StorageEvent) => {
      const key = account.conn.scoped(historyKey(ownerOf(account.store.getState())))
      if (event.key === key || event.key === null) reloadHistory()
      if (event.key?.startsWith('rchat_layout:')) account.store.getState().reloadLayout()
      if (event.key?.startsWith('rchat_emoji:')) account.store.getState().reloadEmoji()
      if (event.key?.startsWith('rchat_forward:')) account.store.getState().reloadForward()
      if (event.key?.startsWith('rchat_notify:')) account.store.getState().reloadNotify()
      if (event.key?.startsWith('rchat_typing:')) account.store.getState().reloadTyping()
      if (event.key?.startsWith('rchat_anim:')) account.store.getState().reloadAnim()
      if (event.key?.startsWith('rchat_home:')) account.home.reloadHome()
      if (event.key?.startsWith('rchat_palette:')) account.palettePrefs.reloadPalettePrefs()
    }
    const onWake = () => {
      if (document.visibilityState === 'visible') account.store.getState().pruneNotify()
    }
    window.addEventListener('focus', onWake)
    document.addEventListener('visibilitychange', onWake)
    window.addEventListener('storage', reload)
    return () => {
      window.removeEventListener('focus', onWake)
      document.removeEventListener('visibilitychange', onWake)
      window.removeEventListener('storage', reload)
      stopHistory()
      stopPolicy()
      stopCounts()
      stopIndex()
      stopHome()
    }
  }, [account])
  return null
}

function OverlayLayer() {
  const account = useAccount()
  const target = useStore(s => s.profilePostLink)
  const closePost = useStore(s => s.closeProfilePost)
  const ready = useStore(s => !!s.me || s.guest)
  const restricted = useStore(s => setupRequired(s.me))
  const local = useP2p(s => s.home || !!s.server)
  if (!ready) return null
  if (restricted && !local) return <AdminDialogHost />
  return (
    <>
      <AdminDialogHost />
      <AppPreview />
      <ServerDialogs />
      <FolderDialog />
      <SeparatorDialog />
      <HeldReminderRunner />
      <SealEarlierDialog />
      <AddFriendsDialog />
      <PollVotersDialog />
      <ScheduledDialog />
      <MissedDialog />
      <HostedLeaderboard />
      <ServerSettings />
      <AuditLogDialog />
      <WebhooksDialog />
      <PermsDialog />
      <HostedChannelFeatures />
      <TimeoutDialog />
      <MemberNotesHost />
      <ServerProfileDialog />
      <HostedInviteDialog />
      <BanDialog />
      <ReportDialog />
      <ReportsPanel />
      <ExternalLinkDialog />
      <SettingsMenu />
      <MediaLightbox />
      <E2eeDialogs />
      <ConfirmDialog />
      <SlowCheckDialog />
      <ProfileCard />
      {target &&
        account === client.shown() &&
        (target.kind === 'profile' ? (
          <ProfileLinkPage author={target.author} />
        ) : (
          <ProfilePostDialog target={target} onClose={closePost} />
        ))}
      <ContextMenu />
      <ReactionPickerHost />
    </>
  )
}

// Phones and mid-width screens: the side panel covers the screen; wide screens: it sits beside the messages at its width.
const sidePanelCls =
  'fixed inset-x-0 top-app z-page h-app bg-surface max-lg:safe-x lg:relative lg:top-0 lg:z-auto lg:grid lg:h-full lg:w-pane-panel lg:shrink-0 lg:grid-cols-panel lg:border-l lg:border-outline-variant'

const PANE_LABELS = {
  channels: 'Resize channel list',
  members: 'Resize member list',
  panel: 'Resize side panel',
} as const

// The handle on the edge of one of the panes beside the messages.
function PaneHandle({ pane, edge }: { pane: Pane; edge: 'start' | 'end' }) {
  const { widths, setWidth } = usePaneWidths()
  return (
    <ResizeSplit
      label={PANE_LABELS[pane]}
      edge={edge}
      size={paneWidth(widths, pane)}
      bounds={PANE_BOUNDS[pane]}
      onSize={(width, final) => setWidth(pane, width, final)}
    />
  )
}

function Chat() {
  const identity = useP2pApp()
  const p2p = identity?.p2p

  const account = useAccount()
  const { store } = account
  const router = useRouter()
  const me = useStore(s => s.me)
  const guest = useStore(s => s.guest)
  const view = useStore(s => s.view)
  const atHome = useStore(s => s.home)
  const invite = useStore(s => s.invite)
  const configLink = useStore(s => s.configLink)
  const postLink = useStore(s => s.profilePostLink)
  const dialog = useStore(s => s.activeDialog)
  const confirming = useStore(s => s.confirm !== null)
  const panel = useStore(s => s.panel)
  const server = view?.kind === 'channel' ? view.server : null
  const channel = view?.kind === 'channel' ? view.channelId : null
  const threadChannel = panel?.kind === 'thread' ? panel.root.channel_id : null
  useGuestPostingCheck(server, channel)
  useGuestPostingCheck(server, threadChannel !== channel ? threadChannel : null)
  const bootError = useStore(s => s.bootError)
  const signedOut = useStore(s => s.signedOut)
  const p2pHome = useP2p(s => s.home) && me !== null
  // A P2P conversation opened from the DM list shows beside it, not in the P2P home.
  const p2pBeside = useP2p(s => s.home && s.dmList && s.chat !== null) && me !== null
  const p2pRoom = useP2p(s => s.chat?.room ?? null)
  const p2pServer = useP2p(s => s.server !== null) && me !== null
  const p2pChannel = useP2p(s => (s.server ? `${s.server.room}/${s.server.ch}` : null))
  // The thread or search panel of the open peer conversation.
  const p2pPanelKind = useP2p(s => (s.server || (s.home && s.chat && !s.chat.ch) ? s.panel : null))
  const p2pPanel = me !== null ? p2pPanelKind : null
  const [opened, setOpened] = useState<{ side: DrawerSide; opener: HTMLElement | null } | null>(
    null
  )
  const drawer = opened?.side
  const closeDrawer = useCallback(() => setOpened(null), [])
  const narrow = useMedia('(width < 48rem)')
  useAppKeys()
  useShortcutsKey()
  useAccountKeys()
  useHistoryKeys()
  useRailKeys(
    {
      entries: () => {
        const s = account.store.getState()
        return railEntries(railServers(s), x => x.name, s.layout.servers)
      },
      open: name => void account.store.getState().openServer(name),
    },
    () => account.store.getState().goHome()
  )
  useCaptureWatch()
  const phoneId = useId()
  const phone = usePhonePage(p2pHome || p2pServer ? (identity?.localId ?? null) : null)
  const page = narrow ? phone.page : 'home'
  usePhoneBack(account, narrow && !!(me || guest), page === 'home')
  const singleColumnMembers = useMedia('(width < 64rem)')
  const { widths } = usePaneWidths()
  // The member list of a P2P server on wide screens (on by default, like instance servers).
  const [p2pMembers, setP2pMembers] = useState(true)
  const membersDrawer = singleColumnMembers && (p2pServer || (!p2pHome && view?.kind === 'channel'))
  const drawerAvailable = drawer === 'left' ? narrow : membersDrawer
  useEffect(() => {
    if (drawer && !drawerAvailable) closeDrawer()
  }, [drawer, drawerAvailable, closeDrawer])

  const guestBlocked = useStore(s => s.guest && !s.settings.guests_enabled)
  useEffect(() => {
    if (!guestBlocked) return
    logoutForLogin(account)
    store.getState().setError('Guest access is disabled')
    if (client.ownsHistoryEntry(account)) router.replace('/login')
  }, [account, guestBlocked, router, store])

  const authExpired = useStore(s => s.authExpired)
  useEffect(() => {
    if (!authExpired) return
    store.setState({ authExpired: false })
    store.getState().setError('Your session has ended. Please sign in again.')
    if (client.ownsHistoryEntry(account)) {
      const { pathname, search, hash } = window.location
      const hint = confirmationHint(account)
      router.replace(
        loginHref(
          pathname + search + hash,
          hint ? { username: hint.username, host: account.conn.host } : routeOwnerFor(account)
        )
      )
    }
  }, [account, authExpired, router, store])

  // The place the address restores on load keeps the P2P home open (it comes back from its
  // session key); a change of view after that closes it.
  const settled = useRef(false)
  const place = view ? viewKey(view) : null
  const lastView = useRef(place)
  useEffect(() => {
    if (lastView.current === place) return
    lastView.current = place
    closeDrawer()
    if (store.getState().panel?.kind === 'thread') store.getState().closePanel()
    if (settled.current) p2p?.closeHome()
  }, [place, store, closeDrawer])
  useEffect(() => {
    if (view !== null || atHome) settled.current = true
  }, [view, atHome])

  const friendsOpen = panel?.kind === 'friends'
  useEffect(() => {
    if (friendsOpen) closeDrawer()
  }, [friendsOpen, closeDrawer])

  useEffect(() => {
    closeDrawer()
  }, [p2pHome, p2pServer, p2pChannel, p2pRoom, closeDrawer])

  // A P2P server's thread or search takes the panel's place.
  useEffect(() => {
    if (!p2pPanel) return
    const kind = store.getState().panel?.kind
    if (kind === 'thread' || kind === 'search') store.getState().closePanel()
  }, [p2pPanel, store])

  const paletteOpen = usePaletteUi(s => s.open)
  const adminOpen = useStore(s => s.adminPage !== null)
  const sidePanel = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if ((!me && !guest) || dialog || confirming || paletteOpen || adminOpen || page !== 'home')
      return
    const peer = p2pServer || (p2pHome && !!p2pRoom)
    if (!peer && (p2pHome || !view)) return
    const find = (e: KeyboardEvent) => {
      if (
        e.defaultPrevented ||
        e.isComposing ||
        e.repeat ||
        !(e.ctrlKey || e.metaKey) ||
        e.altKey ||
        e.shiftKey ||
        e.key.toLowerCase() !== 'f'
      )
        return
      e.preventDefault()
      const field = sidePanel.current?.querySelector<HTMLInputElement>('[data-message-search]')
      if (field) field.focus()
      else if (peer) identity?.p2pSearch.open()
      else store.getState().openSearch()
    }
    window.addEventListener('keydown', find)
    return () => window.removeEventListener('keydown', find)
  }, [
    me,
    guest,
    dialog,
    confirming,
    paletteOpen,
    adminOpen,
    page,
    p2pServer,
    p2pHome,
    p2pRoom,
    view,
    identity,
    store,
  ])
  const swipeTo = useCallback((side: DrawerSide | null) => {
    setOpened(side ? { side, opener: null } : null)
  }, [])
  const swipe = useDrawerSwipe(
    narrow &&
      page === 'home' &&
      !!(me || guest) &&
      !dialog &&
      !confirming &&
      !paletteOpen &&
      !adminOpen &&
      !panel &&
      !p2pPanel &&
      !invite &&
      !configLink,
    membersDrawer,
    drawer ?? null,
    swipeTo
  )
  const shownDrawer = (drawerAvailable && drawer) || swipe.preview
  useEffect(() => {
    if (dialog || confirming || paletteOpen || adminOpen) closeDrawer()
  }, [dialog, confirming, paletteOpen, adminOpen, closeDrawer])

  if (!me && !guest) {
    if (signedOut) return <SignedOutAccount account={account} />
    if (postLink && postLink.kind !== 'peer')
      return (
        <>
          {postLink.kind === 'profile' ? (
            <ProfileLinkPage author={postLink.author} />
          ) : (
            <PublicPostPage target={postLink} />
          )}
          <ProfileCard />
          <MediaLightbox />
          <ContextMenu />
        </>
      )
    return (
      <>
        {!invite && !configLink && (
          <Stack gap="none" justify="center" place="h-app">
            <Surface tone="plain" radius="none" pad="xl" gap="2xs" align="center">
              <span className="text-center text-on-surface-variant">Loading RChat</span>
              {bootError && (
                <span className="text-center text-sm text-on-surface-variant">
                  {bootError}. Retrying…
                </span>
              )}
              <BootProxyNote />
            </Surface>
          </Stack>
        )}
        <InvitePage />
        <ConfigLinkPage />
        <ViewingPrompt />
      </>
    )
  }

  const isChannel = view?.kind === 'channel'
  const openDrawer = (side: DrawerSide, event?: MouseEvent<HTMLElement>) => {
    setOpened({ side, opener: event?.currentTarget ?? null })
  }
  const openLeft = (event?: MouseEvent<HTMLElement>) => openDrawer('left', event)
  const openRight = (event?: MouseEvent<HTMLElement>) => openDrawer('right', event)

  return (
    <div
      data-phone-shell
      onPointerDownCapture={narrow ? holdComposerLayout : undefined}
      onMouseDownCapture={narrow ? holdComposerLayout : undefined}
      ref={swipe.root}
      className="flex h-app flex-col overflow-hidden safe-x"
      style={paneVars(widths) as CSSProperties}
    >
      <SkipLink />
      <AnnouncementBanner />
      {narrow && <TrustChip phone />}
      {narrow && <PhoneNavigation id={phoneId} page={phone.tab} show={phone.show} />}
      <div
        id={`${phoneId}-panel-home`}
        role={narrow ? 'tabpanel' : undefined}
        aria-labelledby={narrow ? `${phoneId}-${phone.homeTab}` : undefined}
        className={`min-h-0 flex-1 overflow-hidden ${page === 'home' ? 'flex' : 'hidden'}`}
      >
        <div data-shell-nav className="relative hidden h-full md:flex">
          <ServerRail />
          {p2pServer ? <P2pServerSidebar /> : (!p2pHome || p2pBeside) && <ChannelSidebar />}
          {(p2pServer || !p2pHome || p2pBeside) && <PaneHandle pane="channels" edge="end" />}
        </div>
        {p2pServer ? (
          <P2pChannelPane
            onMenu={openLeft}
            onMembers={singleColumnMembers ? openRight : () => setP2pMembers(o => !o)}
            membersOpen={p2pMembers}
          />
        ) : p2pBeside ? (
          <P2pDmPane onMenu={openLeft} />
        ) : p2pHome ? (
          <P2pHome onMenu={openLeft} />
        ) : view === null && atHome ? (
          <HomePage onMenu={openLeft} />
        ) : (
          <MessagePane onMenu={openLeft} onMembers={openRight} />
        )}
        {isChannel && !panel && !p2pHome && !p2pServer && (
          <div className="relative hidden h-full lg:flex">
            <MemberSidebar />
            <PaneHandle pane="members" edge="start" />
          </div>
        )}
        {p2pServer && p2pMembers && !p2pPanel && (
          <div className="relative hidden h-full lg:flex">
            <P2pMemberList />
            <PaneHandle pane="members" edge="start" />
          </div>
        )}
        {p2pPanel && (
          <div ref={sidePanel} className={sidePanelCls}>
            {p2pPanel === 'thread' ? <P2pThreadPanel /> : <P2pSearchPanel />}
            {!singleColumnMembers && <PaneHandle pane="panel" edge="start" />}
          </div>
        )}
        {panel && !p2pPanel && (
          <div ref={sidePanel} className={sidePanelCls}>
            {!singleColumnMembers && <PaneHandle pane="panel" edge="start" />}
            {panel.kind === 'thread' ? (
              <ThreadPanel />
            ) : panel.kind === 'search' ? (
              <SearchPanel />
            ) : (
              <FriendsPanel />
            )}
          </div>
        )}
      </div>
      {narrow &&
        (['inbox', 'you'] as const).map(tab => (
          <div
            key={tab}
            id={`${phoneId}-panel-${tab}`}
            role="tabpanel"
            hidden={page !== tab}
            aria-labelledby={`${phoneId}-${tab}`}
            className="min-h-0 flex-1 overflow-hidden"
          >
            {page === tab &&
              (tab === 'inbox' ? <InboxPanel afterJump={phone.returnFromInbox} /> : <PhoneYou />)}
          </div>
        ))}
      {shownDrawer && (
        <Drawer
          side={shownDrawer}
          active={drawer === shownDrawer}
          dragging={swipe.preview !== null}
          label={shownDrawer === 'left' ? 'Navigation' : 'Members'}
          opener={opened?.opener ?? null}
          onClose={closeDrawer}
        >
          {shownDrawer === 'left' ? (
            <DrawerClose.Provider value={closeDrawer}>
              <ServerRail />
              {p2pServer ? <P2pServerSidebar /> : (!p2pHome || p2pBeside) && <ChannelSidebar />}
            </DrawerClose.Provider>
          ) : p2pServer ? (
            <P2pMemberList />
          ) : (
            <MemberSidebar />
          )}
        </Drawer>
      )}
      <AdminHost />
      <RoomVisitHost />
      <InboxHost />
      <PaletteHost />
      <MotionHost />
      <ViewingPrompt />
      <P2pDialogs />
      <InvitePage />
      <ConfigLinkPage />
    </div>
  )
}
