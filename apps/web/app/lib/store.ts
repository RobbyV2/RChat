import { VIEWED_HISTORY_ENABLED } from './offline/availability'
import { viewedHistory } from './offline/viewed'
import { createStore } from 'zustand/vanilla'
import { client } from './client/client'
import { AccountSession } from './client/session'
import { useStore } from './client/react'

export { useStore }
import { defaultViewing, channelTarget, cleanupRemoval, eventRoom } from './viewing'
import { clearHiddenForward } from './forward_viewing'
import { forgetLocated } from './forward_locate'
import { forgetPlaceLocations } from './place_locations'
import { NO_PINGS } from './pings'
import { NO_GROUP_PINGS } from './group_pings'
import { EMPTY_NOTIFY, allowsAlert, pingToast, resolve as resolveNotify } from './notify'
import { stageNotice } from './room_events'
import { hostedEventChannel, openHostedEventRoom } from './room_event_navigation'
import { maskOf } from './profanity'
import { EMPTY_PREFS } from './emoji'
import { DEFAULT_ROUTE } from './call_choice'
import { emptyLayout } from './nav_layout'
import { NO_DM_EDGE } from './dm_list'
import { DEFAULT_FEATURES } from './features'
import { SELF_AUDIO_IDLE } from './voice_layout'
import { DEFAULT_LINK_PREFS } from './link_safety'
import { NO_TIMERS } from './disappearing'
import { DEFAULT_PREVIEW_MODE } from './link_previews'
import type { RChatState } from './store_types'
import {
  Ended,
  emptyPage,
  emptySearch,
  errorText,
  inSession,
  pageLoader,
  routeEvent,
  sessionMark,
  type Handlers,
} from './slices/ctx'
import { presenceSlice } from './slices/presence'
import { readsSlice } from './slices/reads'
import { messagesSlice } from './slices/messages'
import { serversSlice } from './slices/servers'
import { rtcSlice, withoutVoiceRooms } from './slices/rtc'
import { BOOT_RETRY_MS, sessionSlice } from './slices/session'
import { menuActions, uiSlice } from './slices/ui'
import { E2EE_EMPTY, e2eeSlice } from './slices/e2ee'

import { friendsInitial, friendsSlice } from './friends_store'
import { pollsSlice } from './polls_store'
import { onlyYouInitial, onlyYouSlice } from './only_you_store'
import { scheduledInitial, scheduledSlice } from './scheduled_store'
import { ownLoadsInitial } from './own_loads'
import { selectionInitial, selectionSlice } from './selection_store'
import { ANIM_DEFAULT } from './motion/setting'
import type { BlockedUser, ServerSummaryLite, WsEvent } from './types'

export * from './attachments'
export { siteSettings } from './features'
export * from './selectors'
export * from './store_types'
export * from './view'
export { Ended, errorText, inSession, sessionMark }
export { BOOT_RETRY_MS }

export const IGNORED = [
  'bulk_delete_progress',
  'friend_added',
  'friend_presence',
  'friend_removed',
  'friend_request_added',
  'friend_request_removed',
  'poll_updated',
  'poll_voted',
  'privacy_changed',
  'scheduled_removed',
  'scheduled_updated',
  'notice',
  'application_changed',
  'grants_changed',
  'sessions_changed',
  'staff_view_opened',
  'seal_job_progress',
  'members_purged',
  'automations_changed',
  'commands_changed',
  'p2p_hook_queued',
  'remote',
  'room_content',
  'room_updated',
  'room_voice',
  'room_rtc',
  'reports_changed',
  'room_event',
  'inbox',
  'tokens_revoked',
  'user_shown',
] as const satisfies readonly WsEvent['type'][]
type Ignored = (typeof IGNORED)[number]

export function createChatStore(acct: AccountSession) {
  const { files: p2p, relays: relayBook } = acct
  const home = acct.conn
  const { canView, instanceTarget, useViewing } = acct.viewing
  let routed: readonly Handlers[] = []

  // The handler tables `applyWsEvent` routes through, after the friends, polls and selection hooks.
  const eventTables = () => routed

  let trimMessageWindows!: () => void
  let followMessages!: (s: RChatState, prev: RChatState) => void
  let forgetChannelViews: (keys: string[]) => void = () => {}

  let sessionHub!: ReturnType<typeof sessionSlice>
  let bindRtcMedia!: () => () => void
  let followVoiceRights!: (s: RChatState, prev: RChatState) => void
  let followE2ee!: (s: RChatState, prev: RChatState) => void
  let stopE2ee!: () => void
  let unbindMedia: (() => void) | undefined
  const chatStore = createStore<RChatState>()((set, get) => {
    const { confirmDeleteMessage, noteMemberTimeouts, noteTimeout } = menuActions(
      { getState: get, setState: set },
      acct.lifetime.inSession
    )
    const epochs: Record<string, number> = {}
    const loadPage = pageLoader(epochs, acct.lifetime.sessionMark)

    const presenceHub = presenceSlice(set, get, { acct })
    const { forgetTyping, noteTyper } = presenceHub

    const uiHub = uiSlice(set, get, { acct, forgetTyping })
    const {
      act,
      alertUser,
      armExpiry,
      fail,
      forgetServerRules,
      limitedAt,
      notifyOwner,
      pinSelf,
      readCallRoute,
      readEmoji,
      readForward,
      readLayout,
      readNotify,
      readProfanity,
      readSpoilers,
      readTyping,
      readAnim,
      saveCallRoute,
      saveEmoji,
      saveForward,
      saveLayout,
      saveNotify,
      saveProfanityOn,
      saveShowSpoilers,
      saveTypingOn,
      saveAnim,
      selfDmId,
      systemNotice,
      toast,
      useNotify,
      useProfanity,
    } = uiHub

    const friendsHub = friendsSlice({ acct, set, get, act, loadPage, toast, fail, errorText })
    const selectionHub = selectionSlice({
      acct,
      set,
      get,
      toast,
      fail,
      dropDeleted: (ids, threadRootId, server) => {
        for (const id of ids) if (findMessage(id)) dropDeleted(id, threadRootId, server, false)
      },
    })

    const e2eeHub = e2eeSlice(set, get, { acct })
    followE2ee = e2eeHub.follow
    stopE2ee = e2eeHub.forget

    const rtcHub = rtcSlice(set, get, { acct, act, fail, saveCallRoute })
    bindRtcMedia = rtcHub.bindMedia
    followVoiceRights = rtcHub.followVoiceRights
    const { applyMic, endRtc, endVoiceMedia, joins } = rtcHub

    const readsHub = readsSlice(set, get, {
      acct,
      alertUser,
      detached: key => detached(key),
      friendsHub,
    })
    const {
      clearAnchor,
      forgetReads,
      groupAlert,
      lateAnchor,
      loadUnreads,
      placeAnchor,
      readQueue,
    } = readsHub

    const messagesHub = messagesSlice(set, get, {
      acct,
      act,
      alertUser,
      banCheck: (e, server) => banCheck(e, server),
      clearAnchor,
      clearView: (...a) => sessionHub.clearView(...a),
      confirmDeleteMessage,
      epochs,
      fail,
      groupAlert,
      lateAnchor,
      noteBlocked: (...a) => sessionHub.noteBlocked(...a),
      noteTyper,
      noteUnblocked: (...a) => sessionHub.noteUnblocked(...a),
      navigationIntent: (): (() => boolean) => sessionHub.navigationIntent(),
      openChannelAt: (...a) => sessionHub.openChannelAt(...a),
      openDmAt: (...a) => sessionHub.openDmAt(...a),
      persistGuestServers: (...a) => sessionHub.persistGuestServers(...a),
      pinSelf,
      readsHub,
      saveForward,
      saveLayout,
      selfDmId,
      toast,
    })
    const {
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
    } = messagesHub

    const pollsHub = pollsSlice({
      acct,
      get,
      act,
      patch: patchReactions,
      find: findMessage,
      errorText,
    })

    const scheduledHub = scheduledSlice({ acct, set, get, toast, errorText })
    const onlyYouHub = onlyYouSlice({ acct, set, get })

    const serversHub = serversSlice(set, get, {
      refreshTypingFeatures: presenceHub.refreshTypingFeatures,
      acct,
      act,
      noteMemberTimeouts,
      noteTimeout,
      applyMic,
      askP2p,
      atHome: (...a) => sessionHub.atHome(...a),
      bumpDmGen: messagesHub.bumpDmGen,
      clearView: (...a) => sessionHub.clearView(...a),
      dmPager,
      dropEditIn,
      dropGrant: (...a) => sessionHub.dropGrant(...a),
      dropLinkCards,
      endVoiceMedia,
      epochs,
      expireSession: (...a) => sessionHub.expireSession(...a),
      fail,
      forgetPending,
      forgetReads,
      forgetServerRules,
      forgetViews,
      guestLocked: (...a) => sessionHub.guestLocked(...a),
      liveKey,
      loadPage,
      loadUnreads,
      lockedOut: (...a) => sessionHub.lockedOut(...a),
      mapLists,
      mapTails,
      persistGrants: (...a) => sessionHub.persistGrants(...a),
      persistGuestNames: (...a) => sessionHub.persistGuestNames(...a),
      persistGuestServers: (...a) => sessionHub.persistGuestServers(...a),
      presenceHub,
      reauthorLinkCards,
      refetchMe: (...a) => sessionHub.refetchMe(...a),
      rememberGuestName: (...a) => sessionHub.rememberGuestName(...a),
      saveLayout,
      saveNotify,
      syncUrl: (...a) => sessionHub.syncUrl(...a),
      systemNotice,
      tails,
      views,
    })
    const {
      banCheck,
      dropServer,
      ensureMembership,
      enterServer,
      fetchServer,
      leaveForSafety,
      leaveServerView,
      pruneServers,
      putServer,
      refreshMemberInfo,
      serverPager,
    } = serversHub

    sessionHub = sessionSlice(set, get, {
      acct,
      act,
      armExpiry,
      askP2p,
      closedDms,
      detached,
      dmPager,
      dropLinkCards,
      dropServer,
      endRtc,
      resetCallEvents: rtcHub.resetCallEvents,
      recoverCallHistory: rtcHub.recoverCallHistory,
      ensureMembership,
      enterServer,
      fail,
      fetchPage,
      fetchServer,
      firstPage,
      forgetTyping,
      friendsHub,
      headLoad,
      historyGen,
      joins,
      lateAnchor,
      leaveForSafety,
      leaveServerView,
      limitedAt,
      loadAround,
      loadPage,
      loadPins,
      loadUnreads,
      loadingHead,
      messagesHub,
      newHistory,
      notifyOwner,
      openMessageAt,
      pinSelf,
      placeAnchor,
      pollsHub,
      presenceHub,
      pruneServers,
      putServer,
      readCallRoute,
      readEmoji,
      readForward,
      readLayout,
      readNotify,
      readProfanity,
      readQueue,
      readSpoilers,
      readTyping,
      readAnim,
      readsHub,
      refreshMemberInfo,
      reopenDm,
      saveCallRoute,
      saveEmoji,
      saveLayout,
      saveNotify,
      saveProfanityOn,
      saveShowSpoilers,
      saveTypingOn,
      saveAnim,
      scheduledHub,
      onlyYouHub,
      selectionHub,
      serverPager,
      serversHub,
      systemNotice,
      toast,
      uiHub,
      useNotify,
      useProfanity,
      views,
    })
    forgetChannelViews = messagesHub.forgetViews
    trimMessageWindows = messagesHub.trimWindows
    followMessages = messagesHub.followMessages

    const tables = [
      presenceHub.handlers,
      readsHub.handlers,
      serversHub.handlers,
      messagesHub.handlers,
      rtcHub.handlers,
      sessionHub.handlers,
      e2eeHub.handlers,
    ]
    type Routed =
      | keyof typeof presenceHub.handlers
      | keyof typeof readsHub.handlers
      | keyof typeof serversHub.handlers
      | keyof typeof messagesHub.handlers
      | keyof typeof rtcHub.handlers
      | keyof typeof sessionHub.handlers
      | keyof typeof e2eeHub.handlers
    const unrouted: Record<Exclude<WsEvent['type'], Routed | Ignored>, never> = {}
    void unrouted
    routed = tables

    return {
      e2ee: E2EE_EMPTY,
      token: null,
      me: null,
      tour: null,
      guest: false,
      guestPosting: {},
      guestServers: ['rchat'],
      guestGrants: {},
      guestNames: {},
      guestVoiceName: null,
      channelLabelEpoch: 0,
      channelLabelEpochs: {},
      servers: {},
      onboardingUpdates: {},
      members: {},
      hoisted: {},
      memberInfo: {},
      memberInfoTrim: {},
      adminChanges: {},
      interacted: {},
      bans: {},
      adminServers: emptyPage<ServerSummaryLite>(),
      blocked: {},
      presenceChoices: {},
      blockList: emptyPage<BlockedUser>(),
      ...friendsInitial(),
      ...selectionInitial(),
      ...scheduledInitial(),
      ...onlyYouInitial(),
      ...ownLoadsInitial(),
      sealJobs: {},
      roomEventsRev: {},
      eventInboxRev: 0,
      reportsRev: {},
      automationsRev: {},
      commandsRev: {},
      grantsRevision: 0,
      applicationsRevision: 0,
      sessionsRevision: 0,
      recoveryReminder: null,
      p2pHooksRev: 0,
      dms: [],
      dmsMore: false,
      dmsEdge: NO_DM_EDGE,
      serversMore: false,
      layout: emptyLayout,
      emoji: EMPTY_PREFS,
      notifyPrefs: EMPTY_NOTIFY,
      typingOn: true,
      typing: {},
      anim: ANIM_DEFAULT,
      showSpoilers: 'click',
      profanityOn: false,
      profanityReady: false,
      profanityFailed: false,
      voice: null,
      call: null,
      callRoute: DEFAULT_ROUTE,
      p2pCallFailed: {},
      voiceUsers: {},
      voiceServers: {},
      voiceMuted: {},
      voiceHushed: {},
      voiceAudio: {},
      voiceStage: {},
      timeouts: {},
      profileLocks: {},
      p2pAvailability: {},
      rtcTick: 0,
      selfAudio: SELF_AUDIO_IDLE,
      view: null,
      home: false,
      invite: null,
      configLink: null,
      profilePostLink: null,
      messages: {},
      older: {},
      newer: {},
      stale: {},
      focus: {},
      outbox: {},
      slowPosts: {},
      reads: {},
      readsReady: false,
      unreadsCut: false,
      pings: NO_PINGS,
      groupPings: NO_GROUP_PINGS,
      unreadAnchor: {},
      atBottom: {},
      signedOut: false,
      authExpired: false,
      providerConfirmation: undefined,
      bootError: null,
      wsStatus: 'red',
      theme: client.device.theme,
      streamer: client.device.streamer,
      avatarMode: client.device.avatarMode,
      animateMode: client.device.animateMode,
      iceHelpers: true,
      linkPrefs: DEFAULT_LINK_PREFS,
      previewMode: DEFAULT_PREVIEW_MODE,
      dmTimers: NO_TIMERS,
      iceRelay: false,
      relayPrefs: relayBook.prefs,
      relayPrompt: null,
      contextMenu: null,
      reactPicker: null,
      profile: null,
      activeDialog: null,
      confirm: null,
      confirmSeq: 0,
      panel: null,
      inboxOpen: false,
      pending: {},
      notices: [],
      noticesPaused: false,
      drafts: {},
      replying: {},
      forwardClip: null,
      forwardShowSource: null,
      linkCards: {},
      toast: null,
      staffAsk: null,
      staffShut: null,
      staffOpen: [],
      pins: null,
      threads: null,
      composerFocus: null,
      editing: null,
      search: emptySearch(),
      error: null,
      adminOverview: null,
      adminPage: null,
      brand: null,
      settingsLoaded: false,
      madeAt: null,
      settings: {
        profanity_filter: false,
        profanity_targets: {
          messages: true,
          links: true,
          usernames: true,
          server_names: true,
          channel_names: true,
          role_names: true,
          file_names: true,
          bios: true,
          channel_topics: true,
          category_names: true,
        },
        ...DEFAULT_FEATURES,
        e2ee_compliance_key: null,
      },

      instance: null,
      instanceHost: '',

      ...friendsHub.actions,
      ...pollsHub.actions,
      ...scheduledHub.actions,
      ...onlyYouHub.actions,
      ...selectionHub.actions,

      noteTyping: presenceHub.noteTyping,

      ...readsHub.actions,
      ...messagesHub.actions,

      ...serversHub.actions,
      ...uiHub.actions,
      ...rtcHub.actions,
      ...sessionHub.actions,
      ...e2eeHub.actions,

      applyWsEvent: ev => {
        if (VIEWED_HISTORY_ENABLED) viewedHistory(acct)?.event(ev)
        forgetLocated(acct, ev)
        forgetPlaceLocations(acct, ev)
        const room = eventRoom(ev)
        const target = room && instanceTarget(get(), room.server, room.id)
        if (room && (target ? !canView(target) : get().channelLabelEpoch > 0)) {
          cleanupRemoval(ev, id => p2p.forgetMessage(id))
          return
        }
        if (friendsHub.onEvent(ev)) return
        if (pollsHub.onEvent(ev)) return
        if (scheduledHub.onEvent(ev)) return
        if (onlyYouHub.onEvent(ev)) return
        if (selectionHub.onEvent(ev)) return
        if (ev.type === 'application_changed') {
          if (ev.username === get().me?.username)
            set(s => ({ applicationsRevision: s.applicationsRevision + 1 }))
          return
        }
        if (ev.type === 'grants_changed') {
          if (ev.username === get().me?.username)
            set(s => ({ grantsRevision: s.grantsRevision + 1 }))
          return
        }
        if (ev.type === 'sessions_changed') {
          if (ev.username === get().me?.username)
            set(s => ({ sessionsRevision: s.sessionsRevision + 1 }))
          return
        }
        if (ev.type === 'p2p_hook_queued') {
          if (ev.username === get().me?.username) set(s => ({ p2pHooksRev: s.p2pHooksRev + 1 }))
          return
        }
        if (ev.type === 'commands_changed') {
          set(s => ({ commandsRev: { ...s.commandsRev, [ev.server]: ev.version } }))
          return
        }
        if (ev.type === 'automations_changed') {
          set(s => ({
            automationsRev: {
              ...s.automationsRev,
              [ev.server]: (s.automationsRev[ev.server] ?? 0) + 1,
            },
          }))
          return
        }
        if (ev.type === 'room_event' || ev.type === 'inbox') {
          const s = get()
          const { server, channel_id: id } = ev
          if (!s.me || !s.settings.room_events) return
          if (ev.type === 'inbox' && ev.username !== s.me.username) return
          if (!s.me.servers.some(x => x.name === server)) {
            // A member can receive a reminder before opening the page of
            // server memberships containing this room. Verify it first.
            if (s.serversMore && ev.type === 'inbox') {
              void s.ensureServers([server]).then(
                acct.lifetime.inSession(() => {
                  if (get().me?.servers.some(x => x.name === server)) get().applyWsEvent(ev)
                }),
                () => {}
              )
            }
            return
          }
          set({
            roomEventsRev: { ...s.roomEventsRev, [server]: (s.roomEventsRev[server] ?? 0) + 1 },
            eventInboxRev: s.eventInboxRev + Number(ev.type === 'inbox'),
          })
          if (ev.type === 'inbox') {
            const now = acct.time.now()
            const rule = resolveNotify(s.notifyPrefs, { kind: 'channel', server, id }, now)
            if (!pingToast(rule) || !allowsAlert(s.notifyPrefs, null, now)) return
            const channel = hostedEventChannel(acct, server, id)
            s.alertFrom({
              key: 'room-event:' + id,
              name:
                ev.what === 'started' && channel?.kind === 'voice' && !s.voiceStage[id]?.live
                  ? 'Stage started'
                  : stageNotice(ev.what),
              action: '',
              actor: null,
              body: channel ? ev.title : '',
              server,
              channel: channel?.name ?? null,
              dm: false,
              message: false,
              generic: 'Room event',
              go: acct.lifetime.inSession(() => openHostedEventRoom(acct, server, id)),
            })
          }
          return
        }
        if (ev.type === 'reports_changed') {
          const key = ev.server ?? ''
          set(s => ({ reportsRev: { ...s.reportsRev, [key]: (s.reportsRev[key] ?? 0) + 1 } }))
          return
        }
        if (ev.type === 'seal_job_progress') {
          if (ev.username === get().me?.username)
            set(s => ({ sealJobs: { ...s.sealJobs, [ev.job.place]: ev.job } }))
          return
        }
        routeEvent(ev, tables)
      },
    }
  })

  const bootstrap = chatStore.getState().bootstrap
  let boot: Promise<void> | undefined
  let restoresPage = false
  chatStore.setState({
    bootstrap(restorePage = true) {
      if (!boot || (restorePage && !restoresPage)) {
        const epoch = acct.lifetime.sessionMark()
        const work = boot
          ? boot.then(() => {
              const { me, guest } = chatStore.getState()
              if (acct.lifetime.sessionMark() === epoch && (me || guest)) return bootstrap(true)
            })
          : bootstrap(restorePage)
        restoresPage = restorePage
        const pending = work.finally(() => {
          if (boot === pending) boot = undefined
        })
        boot = pending
      }
      return boot
    },
  })
  const pristine = { ...chatStore.getState() }
  const resetSessionCaches = () => {
    boot = undefined
    sessionHub.forgetSession()
    // Keep the snapshot reference used by server rendering, including the
    // distinction between an absent optional route and a closed one.
    const initial = chatStore.getInitialState()
    for (const key of Object.keys(initial))
      if (!Object.hasOwn(pristine, key)) Reflect.deleteProperty(initial, key)
    Object.assign(initial, pristine)
    chatStore.setState({ ...pristine }, true)
  }

  let closedVoice = new Set<number>()
  const hideClosedRoom = (s: RChatState) => {
    clearHiddenForward(acct, s)
    const hidden = new Set<number>()
    const voiceRooms = new Set<number>()
    for (const [server, detail] of Object.entries(s.servers)) {
      for (const channel of detail.channels ?? []) {
        const target = channelTarget(s.me?.username ?? null, 'instance', server, channel, home)
        if (channel.kind === 'voice') voiceRooms.add(channel.id)
        if (!canView(target)) hidden.add(channel.id)
      }
    }
    // A voice room opened here gets its current roster again.
    const reopened = [...closedVoice].some(id => voiceRooms.has(id) && !hidden.has(id))
    closedVoice = new Set([...voiceRooms].filter(id => hidden.has(id)))
    if (reopened) home.ws.resubscribe()
    if (!hidden.size) return
    // Without each other's people: rosters drop out while their room is closed here.
    const pruned = withoutVoiceRooms(s, id => hidden.has(id))
    if (Object.keys(pruned).length) chatStore.setState(pruned)
    const keys = new Set<string>()
    for (const [key, list] of Object.entries(s.messages)) {
      if (key.startsWith('c') && hidden.has(Number(key.slice(1)))) {
        keys.add(key)
        for (const root of list) keys.add('t' + root.id)
      } else if (
        key.startsWith('t') &&
        list.some(m => m.channel_id !== null && hidden.has(m.channel_id))
      )
        keys.add(key)
    }
    forgetChannelViews([...keys])
    if (
      s.panel?.kind === 'thread' &&
      s.panel.root.channel_id !== null &&
      hidden.has(s.panel.root.channel_id)
    )
      chatStore.setState({ panel: null })
    const notices = s.notices.filter(
      n =>
        !keys.has(n.key) &&
        !(n.key.startsWith('c') && hidden.has(Number(n.key.slice(1)))) &&
        !(n.key.startsWith('room-event:') && hidden.has(Number(n.key.slice('room-event:'.length))))
    )
    const linkCards = Object.entries(s.linkCards).filter(
      ([, c]) => c?.channel_id == null || !hidden.has(c.channel_id)
    )
    if (notices.length !== s.notices.length || linkCards.length !== Object.keys(s.linkCards).length)
      chatStore.setState({ notices, linkCards: Object.fromEntries(linkCards) })
    const { view, voice } = s
    const voiceTarget = voice && instanceTarget(s, voice.server, voice.channelId)
    if (voiceTarget && !canView(voiceTarget)) s.leaveVoice()
    const target = view?.kind === 'channel' && instanceTarget(s, view.server, view.channelId)
    if (target && !canView(target)) {
      chatStore.setState({
        panel: null,
        pins: null,
        threads: null,
        contextMenu: null,
        profile: null,
        notices: [],
        selection: null,
      })
      s.goHome()
    }
  }
  const unsubscribeViewing = useViewing.subscribe((s, prev) => {
    if (s.revision !== prev.revision) hideClosedRoom(chatStore.getState())
  })
  const trimWindows = () => {
    chatStore.setState({
      messages: {},
      older: {},
      newer: {},
      stale: {},
      focus: {},
      members: {},
      hoisted: {},
      memberInfo: {},
      memberInfoTrim: {},
      typing: {},
      linkCards: {},
      search: emptySearch(),
    })
  }
  const unsubscribeStore = chatStore.subscribe((s, prev) => {
    if (s.servers !== prev.servers) hideClosedRoom(s)
    followVoiceRights(s, prev)
    followE2ee(s, prev)
    followMessages(s, prev)
    if (s.settings !== prev.settings && s.settingsLoaded) sessionHub.p2pGate.settings(s.settings)
    if (
      (acct.mode === 'lite' || acct.mode === 'parked') &&
      ((s.messages !== prev.messages && Object.keys(s.messages).length) ||
        (s.members !== prev.members && Object.keys(s.members).length) ||
        (s.memberInfo !== prev.memberInfo && Object.keys(s.memberInfo).length) ||
        (s.linkCards !== prev.linkCards && Object.keys(s.linkCards).length) ||
        (s.typing !== prev.typing && Object.keys(s.typing).length) ||
        (s.search !== prev.search && s.search.results.length))
    )
      trimWindows()
  })
  let disposed = false
  const clearConnectionCredentials = () => {
    home.ws.stop()
    home.api.setToken(null)
    home.api.setGrants({})
    home.ws.setGrants({})
  }
  return Object.assign(chatStore, {
    setSocket: (on: boolean) => sessionHub.setSocket(on),
    canOpenDm: (id: number) => sessionHub.canOpenDm(id),
    navigationMark: () => sessionHub.navigationMark(),
    cancelNavigation: () => sessionHub.cancelNavigation(),
    resumeView: () => sessionHub.resumeView(),
    trimWindows() {
      trimMessageWindows()
      trimWindows()
    },
    retireCredentials() {
      const expired = chatStore.getState().authExpired
      clearConnectionCredentials()
      acct.rtc.leave()
      acct.files.setAccount(null)
      acct.identities.setAccount(null)
      resetSessionCaches()
      chatStore.setState({ signedOut: true, authExpired: expired })
    },
    menu: menuActions(chatStore, acct.lifetime.inSession),
    eventTables,
    resetSessionCaches,
    tapWs: sessionHub.tapWs,
    bindMedia() {
      if (unbindMedia) return
      const offRtc = bindRtcMedia()
      const offSession = sessionHub.bindSessionMedia()
      unbindMedia = () => {
        offSession()
        offRtc()
      }
    },
    dispose() {
      if (disposed) return
      disposed = true
      client.detach(acct)
      unbindMedia?.()
      unbindMedia = undefined
      unsubscribeStore()
      unsubscribeViewing()
      stopE2ee()
      sessionHub.dispose()
      clearConnectionCredentials()
      resetSessionCaches()
      acct.disposeSideStores()
    },
  })
}

export const getHomeSession = (() => {
  let session: AccountSession
  return () => {
    if (!session || !client.live().includes(session)) {
      session = new AccountSession(client.homeInstance(), defaultViewing)
    }
    return session
  }
})()
client.bindHome(getHomeSession)
export {
  noteMemberTimeouts,
  noteTimeout,
  confirmTransfer,
  revokeAdminFor,
  confirmDeleteMessage,
} from './slices/ui'
export const eventTables = () => client.shown().store.eventTables()
export const tapWs = (tap: (ev: WsEvent) => void) => client.shown().store.tapWs(tap)
export const resetSessionCaches = () => client.shown().store.resetSessionCaches()

export { maskOf }

export const useMask = (own = false, file = false) => useStore(s => maskOf(s, own, file))
