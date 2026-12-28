import { openAccountNotice } from '../client/notice_owner'
import { activeNotices } from '../client/active_notices'
import { resolveNoticeActor } from '../client/view_actor'
import { accountNoticeLabel } from '../instance_label'
import { accountNoticeTag } from '../client/tab_lock'
import { client, shownMenu } from '../client/client'
import { PLACEHOLDER } from '../e2ee/content'
import type { AccountSession } from '../client/session'
// The store's interface state: errors, toasts and notices, menus, dialogs and panels, the
// per-account display preferences, and the confirm builders.

import { staffAsked, staffViewChannel } from '../staff_view'
import { type CallRoute, callRouteSetting } from '../call_choice'
import { type EmojiPrefs, noteUse, setTone, emojiSetting } from '../emoji'
import { type ComposerClip, forgetForwardReceipt, forwardValue, forwardSetting } from '../forward'
import {
  type Layout,
  addToFolder as addIn,
  autoPinSelf,
  mergeServers as mergeIn,
  moveFolder as moveFolderIn,
  moveIntoFolder as moveIntoIn,
  moveServer as moveServerIn,
  newFolderId,
  noteSelfPin,
  pinDm as pinIn,
  placeDm as placeIn,
  renameFolder as renameFolderIn,
  setFolderColor as setFolderColorIn,
  toggleFolder as toggleIn,
  ungroupFolder as ungroupIn,
  unpinDm as unpinIn,
  layoutSetting,
} from '../nav_layout'
import { dmListPrefs, dmQuery, queryKey } from '../dm_list'
import {
  type AlertInput,
  type Notice,
  addNotice,
  desktopText,
  liveNotices,
  nextNoticeEnd,
  pauseNotices,
} from '../notices'
import {
  type NotifyPrefs,
  extendMute,
  keepScopes,
  nextExpiry,
  pruneNotify,
  resetAll as resetAllNotify,
  resetScope,
  setDesktop,
  setKind,
  setLevel,
  setMute,
  setThreadFollow,
  setSuppress,
  notifySetting,
} from '../notify'
import { notifications } from '../platform'
import { inForeground } from '../platform/notifications'
import { maskOf, maskOutsideCode, setMasking, profanitySetting } from '../profanity'
import { dmView, serverNames } from '../selectors'
import { type ShowSpoilers, spoilersSetting } from '../spoilers'
import type { RChatState } from '../store_types'
import { type TimeoutWire, fromWire } from '../timeouts'
import { typingSetting } from '../typing'
import { sameAnim, type AnimPrefs, animSetting } from '../motion/setting'
import { Banned, Ended, type GetState, type SetState, emptySearch, errorText } from './ctx'
import { isSelfDm } from './messages'
import type { StoreApi } from 'zustand'
import type { Cancel } from '../clock'
import { refusalOf, statusOf } from '../api_errors'
import { blockedText } from '../guard_text'

export function menuActions(
  store: Pick<StoreApi<RChatState>, 'getState' | 'setState'>,
  inSession: AccountSession['lifetime']['inSession']
) {
  // Records the running timeouts (or none) of members of `server`, as a moderator sees them.
  const noteMemberTimeouts = (
    server: string,
    members: { username: string; timeout?: TimeoutWire | null }[]
  ) =>
    store.setState(s => {
      const was = s.timeouts[server] ?? {}
      const changed = members.filter(m => m.timeout || was[m.username])
      if (!changed.length) return {}
      const list = { ...was }
      for (const m of changed) {
        if (m.timeout) list[m.username] = fromWire(m.timeout)
        else delete list[m.username]
      }
      return { timeouts: { ...s.timeouts, [server]: list } }
    })

  const noteTimeout = (server: string, username: string, timeout: TimeoutWire | null | undefined) =>
    noteMemberTimeouts(server, [{ username, timeout }])

  const confirmTransfer = (server: string, username: string) =>
    store.getState().askConfirm({
      title: 'Transfer Admin',
      body: "Make this member the server admin? You lose your admin rights and can't take them back.",
      confirm: 'Transfer',
      action: () => void store.getState().transferAdmin(server, username),
    })

  const revokeAdminFor = (server: string, username: string, after?: () => void) => {
    const s = store.getState()
    const revoke = () =>
      void store
        .getState()
        .revokeAdmin(server, username)
        .then(after && inSession(after))
    if (s.me?.username !== username) {
      revoke()
      return
    }
    s.askConfirm({
      title: 'Revoke Admin',
      body: 'Remove your own admin rights? Another admin has to give them back.',
      confirm: 'Revoke',
      action: revoke,
    })
  }

  const confirmDeleteMessage = (id: number, now = false) => {
    const s = store.getState()
    if (now) {
      void s.deleteMessage(id)
      return
    }
    s.askConfirm({
      title: 'Delete Message',
      body: 'Delete this message for everyone? Hold Shift while clicking the trash icon to skip this.',
      confirm: 'Delete',
      action: () => void store.getState().deleteMessage(id),
    })
  }

  return {
    noteMemberTimeouts,
    noteTimeout,
    confirmTransfer,
    revokeAdminFor,
    confirmDeleteMessage,
  }
}

export const noteMemberTimeouts = (
  ...args: Parameters<ReturnType<typeof menuActions>['noteMemberTimeouts']>
) => shownMenu().noteMemberTimeouts(...args)
export const noteTimeout = (...args: Parameters<ReturnType<typeof menuActions>['noteTimeout']>) =>
  shownMenu().noteTimeout(...args)
export const confirmTransfer = (
  ...args: Parameters<ReturnType<typeof menuActions>['confirmTransfer']>
) => shownMenu().confirmTransfer(...args)
export const revokeAdminFor = (
  ...args: Parameters<ReturnType<typeof menuActions>['revokeAdminFor']>
) => shownMenu().revokeAdminFor(...args)
export const confirmDeleteMessage = (
  ...args: Parameters<ReturnType<typeof menuActions>['confirmDeleteMessage']>
) => shownMenu().confirmDeleteMessage(...args)

export interface UiDeps {
  acct: AccountSession
  forgetTyping: (sendStop: boolean) => void
}

export const uiSlice = (set: SetState, get: GetState, deps: UiDeps) => {
  const { acct } = deps
  const home = acct.conn
  const { sessionMark } = acct.lifetime
  const { forgetTyping } = deps

  // When the last 429 was seen; a boot that hit one and opened nothing is retried.
  let limitedAt = 0

  let errorTimer: Cancel | undefined
  let toastTimer: Cancel | undefined
  const fail = (e: unknown) => {
    if (e instanceof Banned || e instanceof Ended) return
    const staff = staffViewChannel(e)
    if (staff !== null && get().me?.is_site_admin) {
      set(s => staffAsked(s, staff))
      return
    }
    if (statusOf(e) === 429) limitedAt = acct.time.now()
    const refused = refusalOf(e)
    const message = refused.kind === 'blocked' ? blockedText(refused.ruleMessage) : errorText(e)
    set({ error: message })
    errorTimer?.()
    errorTimer = acct.time.after(5000, () => {
      if (get().error === message) set({ error: null })
    })
  }

  const act = async (fn: () => Promise<void>, checked = false) => {
    const at = sessionMark()
    try {
      await fn()
    } catch (e) {
      if (checked) throw e
      if (at === sessionMark()) fail(e)
    }
  }

  const readLayout = (username: string | null) => layoutSetting.read(acct.conn, username)

  const readEmoji = (username: string) => emojiSetting.read(acct.conn, username)

  const readCallRoute = (username: string) => callRouteSetting.read(acct.conn, username)

  const saveCallRoute = (route: CallRoute) => {
    const username = get().me?.username
    if (!username || route === get().callRoute) return
    set({ callRoute: route })
    callRouteSetting.write(home, route, username)
  }

  const readForward = (username: string) => {
    const clip = forwardSetting.read(home, username)
    if (!clip) forwardSetting.clear(home, username)
    return clip
  }

  const notifyOwner = () => {
    const { me, guest } = get()
    return me ? me.username : guest ? null : undefined
  }

  const readNotify = (username: string | null) => notifySetting.read(acct.conn, username)

  const readTyping = (owner: string | null) => typingSetting.read(acct.conn, owner)

  const readAnim = (owner: string | null) => animSetting.read(acct.conn, owner)

  const useAnim = (prefs: AnimPrefs) => {
    if (!sameAnim(prefs, get().anim)) set({ anim: prefs })
  }

  const saveAnim = (prefs: AnimPrefs) => {
    const owner = notifyOwner()
    if (owner === undefined) return
    useAnim(prefs)
    animSetting.write(home, prefs, owner)
  }

  const readSpoilers = (owner: string | null) => spoilersSetting.read(acct.conn, owner)

  const saveShowSpoilers = (show: ShowSpoilers) => {
    const owner = notifyOwner()
    if (owner === undefined) return
    if (show !== get().showSpoilers) set({ showSpoilers: show })
    spoilersSetting.write(home, show, owner)
  }

  const readProfanity = (owner: string | null) => profanitySetting.read(acct.conn, owner)

  const useProfanity = (on: boolean) => {
    const s = get()
    if (on !== s.profanityOn || (!on && (s.profanityReady || s.profanityFailed)))
      set({ profanityOn: on, profanityReady: false, profanityFailed: false })
    void setMasking(on).then(ok => {
      if (!on || !get().profanityOn) return
      set({ profanityReady: ok, profanityFailed: !ok })
    })
  }

  const saveProfanityOn = (on: boolean) => {
    const owner = notifyOwner()
    if (owner === undefined) return
    useProfanity(on)
    profanitySetting.write(home, on, owner)
  }

  const saveTypingOn = (on: boolean) => {
    const owner = notifyOwner()
    if (owner === undefined) return
    if (on !== get().typingOn) set({ typingOn: on })
    typingSetting.write(home, on, owner)
    if (!on) forgetTyping(true)
  }

  let expiryTimer: Cancel | null = null

  // One timer, set for the next mute to end; it prunes and sets itself for the one after.
  const armExpiry = () => {
    expiryTimer?.()
    expiryTimer = null
    const now = acct.time.now()
    const next = nextExpiry(get().notifyPrefs, now)
    if (next === null) return
    expiryTimer = acct.time.after(Math.min(next - now + 50, 2 ** 31 - 1), () => {
      expiryTimer = null
      get().pruneNotify()
    })
  }

  const useNotify = (prefs: NotifyPrefs) => {
    set({ notifyPrefs: prefs })
    armExpiry()
  }

  const saveNotify = (next: NotifyPrefs) => {
    const pruned = pruneNotify(next, acct.time.now())
    if (pruned === get().notifyPrefs) return
    useNotify(pruned)
    const owner = notifyOwner()
    if (owner !== undefined) notifySetting.write(home, pruned, owner)
  }

  const forgetServerRules = (name: string) => {
    const channels = new Set((get().servers[name]?.channels ?? []).map(c => c.id))
    for (const [scope, mark] of Object.entries(get().reads))
      if (mark.server === name && scope[0] === 'c') channels.add(Number(scope.slice(1)))
    saveNotify(
      keepScopes(get().notifyPrefs, {
        server: n => n !== name,
        channel: id => !channels.has(id),
        dm: () => true,
      })
    )
  }

  const saveForward = (
    clip: ComposerClip | null,
    source: RChatState['forwardShowSource'] = null,
    keepReceipt = false
  ) => {
    const username = get().me?.username
    if (!username && !get().guest) return
    if (username && !keepReceipt) forgetForwardReceipt(home, username)
    set({ forwardClip: clip, forwardShowSource: source })
    if (username) forwardSetting.write(home, clip, username)
  }

  let toastSeq = 0
  const toast: RChatState['showToast'] = (text, name, peer) => {
    toastSeq += 1
    const id = toastSeq
    set({ toast: { id, text, name, peer } })
    toastTimer?.()
    toastTimer = acct.time.after(4000, () => {
      if (get().toast?.id === id) set({ toast: null })
    })
  }

  const saveEmoji = (next: EmojiPrefs) => {
    const username = get().me?.username
    if (!username || next === get().emoji) return
    set({ emoji: next })
    emojiSetting.write(home, next, username)
  }

  const dmAsk = (layout: Layout) => queryKey(dmQuery(dmListPrefs(layout)))

  const saveLayout = (next: Layout) => {
    const was = get().layout
    if (next === was) return
    set({ layout: next })
    const { me, guest } = get()
    if (me || guest) layoutSetting.write(home, next, me?.username ?? null)
    if (me && dmAsk(next) !== dmAsk(was)) void get().loadMoreDms()
  }

  const selfDmId = () => get().dms.find(isSelfDm)?.id

  const pinSelf = () => {
    if (get().me) saveLayout(autoPinSelf(get().layout, selfDmId()))
  }

  let noticeId = 0
  const systemNotices = activeNotices(acct)
  let noticeTimer: Cancel | null = null
  const scheduleNotices = () => {
    noticeTimer?.()
    noticeTimer = null
    const wait = nextNoticeEnd(get().notices, acct.time.now())
    if (wait === null) return
    noticeTimer = acct.time.after(wait + 20, () => {
      noticeTimer = null
      set(s => ({ notices: liveNotices(s.notices, acct.time.now()) }))
      scheduleNotices()
    })
  }

  const notify = (alert: AlertInput) => {
    noticeId += 1
    const id = noticeId
    set(s => ({ notices: addNotice(s.notices, alert, id, acct.time.now(), s.noticesPaused) }))
    scheduleNotices()
    return get().notices.find(n => n.key === alert.key && (alert.lead === undefined || n.id === id))
  }

  const systemNotice = (lead: string, name: string) =>
    void notify({
      key: '!',
      actor: null,
      action: '',
      body: '',
      server: null,
      channel: null,
      dm: false,
      message: false,
      lead,
      name,
      generic: '',
      go: () => {},
    })

  // A system notification for the same events that toast, only while the tab is in the
  // background. It shows what the toast shows (see `desktopText`), so streamer mode leaves out
  // names and message text.
  const desktopAlert = (notice: Notice) => {
    const username = get().me?.username ?? (get().guest ? null : acct.credentialTarget)
    if (username === undefined || !get().notifyPrefs.desktop || typeof document === 'undefined')
      return
    const origin = acct.conn.origin
    const lock = notice.key === 'parked-inbox' ? acct.tabLock : acct.deliveryLock
    lock.whenHolder(
      origin,
      username,
      acct.lifetime.inSession(() => {
        const system = notifications()
        const state = get()
        if (!state.notifyPrefs.desktop || system.permission() !== 'granted') return
        if (inForeground()) return
        // Mobile alerts can appear on the lock screen. Match the generic push preview there.
        const privateText = state.streamer || !!system.reminder
        const { title, body } = desktopText(notice, privateText)
        const mask = maskOf(state)
        const recipient = resolveNoticeActor(client.book.getState(), acct, notice.key)
        let label = ''
        if (!privateText && !('recipient' in notice && notice.recipient)) {
          if (recipient) {
            const { row, name } = recipient
            label = row.local
              ? row.display + ' · P2P · ' + row.username + '@' + acct.conn.host
              : (row.username ?? 'Guest') + ' · ' + name
          } else if (client.live().length > 1) {
            label = accountNoticeLabel(username, get().instance ?? acct.conn.info, acct.conn.host)
          }
        }
        systemNotices.show(notice.receipt, {
          title: mask(label ? label + ' · ' + title : title),
          body: notice.file ? maskOf(state, false, true)(body) : maskOutsideCode(body, mask),
          tag: accountNoticeTag(acct, notice.key),
          signal: acct.lifetime.sessionMark(),
          renotify: true,
          onClick: acct.lifetime.inSession(() => {
            const { me, guest } = get()
            if (
              acct.conn.origin !== origin ||
              (me?.username ?? (guest ? null : acct.credentialTarget)) !== username ||
              !client.live().includes(acct)
            )
              return
            openAccountNotice(acct, notice.go)
          }),
        })
      })
    )
  }

  const alertUser = (alert: AlertInput) => {
    const notice = notify(
      alert.body.startsWith(PLACEHOLDER.slice(0, 36))
        ? { ...alert, body: 'Encrypted message' }
        : alert
    )
    if (notice) desktopAlert(notice)
  }

  const forget = () => {
    systemNotices.clear()
    errorTimer?.()
    toastTimer?.()
    limitedAt = 0
    noticeTimer?.()
    noticeTimer = null
    expiryTimer?.()
    expiryTimer = null
  }

  const actions: Pick<
    RChatState,
    | 'showToast'
    | 'openSearch'
    | 'closePanel'
    | 'setInboxOpen'
    | 'dismissNotice'
    | 'pauseNotices'
    | 'closeContextMenu'
    | 'openReactPicker'
    | 'closeReactPicker'
    | 'openProfile'
    | 'closeProfile'
    | 'openDialog'
    | 'closeDialog'
    | 'askConfirm'
    | 'closeConfirm'
    | 'setError'
    | 'moveServer'
    | 'moveFolder'
    | 'moveIntoFolder'
    | 'addToFolder'
    | 'mergeServers'
    | 'toggleFolder'
    | 'renameFolder'
    | 'setFolderColor'
    | 'ungroupFolder'
    | 'placeDm'
    | 'setDmList'
    | 'pinDm'
    | 'unpinDm'
    | 'reloadLayout'
    | 'noteEmoji'
    | 'setSkinTone'
    | 'reloadEmoji'
    | 'reloadForward'
    | 'setThreadFollow'
    | 'setNotifyLevel'
    | 'setNotifySuppress'
    | 'setNotifyKind'
    | 'setQuietHours'
    | 'muteScope'
    | 'muteScopes'
    | 'resetNotify'
    | 'resetAllNotify'
    | 'setDesktopNotify'
    | 'reloadNotify'
    | 'pruneNotify'
    | 'setTypingOn'
    | 'setProfanityOn'
    | 'setShowSpoilers'
    | 'reloadTyping'
    | 'setAnim'
    | 'reloadAnim'
  > = {
    showToast: toast,

    openSearch: q =>
      set({
        panel: { kind: 'search' },
        search:
          typeof q === 'string' && q.trim()
            ? { ...emptySearch(), seed: q.trim(), seedN: (get().search.seedN ?? 0) + 1 }
            : emptySearch(),
      }),

    closePanel: () => set({ panel: null }),
    setInboxOpen: open => set({ inboxOpen: open }),

    dismissNotice: id => {
      set(s => ({ notices: s.notices.filter(n => n.id !== id) }))
      scheduleNotices()
    },

    pauseNotices: paused => {
      if (get().noticesPaused === paused) return
      set(s => ({
        noticesPaused: paused,
        notices: pauseNotices(s.notices, paused, acct.time.now()),
      }))
      scheduleNotices()
    },

    closeContextMenu: () => set({ contextMenu: null }),

    openReactPicker: (message, anchor) => set({ reactPicker: { message, anchor } }),
    closeReactPicker: () => set({ reactPicker: null }),
    openProfile: (user, server, x, y) => set({ profile: { user, server, x, y } }),
    closeProfile: () => set(s => (s.profile ? { profile: null } : {})),
    openDialog: dialog => set({ activeDialog: dialog }),
    closeDialog: () => set({ activeDialog: null }),
    askConfirm: req =>
      set(s => ({ confirm: req, confirmSeq: s.confirmSeq + 1, contextMenu: null })),
    closeConfirm: () => set(s => (s.confirm ? { confirm: null } : {})),
    setError: message => set({ error: message }),

    moveServer: (name, index) => {
      const s = get()
      saveLayout(moveServerIn(s.layout, serverNames(s), name, index))
    },

    moveFolder: (id, index) => {
      const s = get()
      saveLayout(moveFolderIn(s.layout, serverNames(s), id, index))
    },

    moveIntoFolder: (name, id, index) => {
      const s = get()
      saveLayout(moveIntoIn(s.layout, serverNames(s), name, id, index))
    },

    addToFolder: (name, id) => {
      const s = get()
      saveLayout(addIn(s.layout, serverNames(s), name, id))
    },

    mergeServers: (name, target) => {
      const s = get()
      const id = newFolderId(s.layout.servers)
      saveLayout(mergeIn(s.layout, serverNames(s), name, target, id))
    },

    toggleFolder: id => saveLayout(toggleIn(get().layout, id)),
    renameFolder: (id, name) => saveLayout(renameFolderIn(get().layout, id, name)),
    setFolderColor: (id, color) => saveLayout(setFolderColorIn(get().layout, id, color)),
    ungroupFolder: id => saveLayout(ungroupIn(get().layout, id)),

    placeDm: (id, zone, index, rows) => {
      const s = get()
      const { pinned, recent } = dmView(s)
      if (zone === 'recent' && dmListPrefs(s.layout).sort !== 'custom') {
        if (s.layout.dmPinned.includes(id))
          saveLayout(noteSelfPin(unpinIn(s.layout, id), selfDmId(), id))
        return
      }
      const order = recent.map(d => d.id)
      const shown = rows ?? { pinned: pinned.map(d => d.id), recent: order }
      const maxId = s.dms.reduce((m, d) => Math.max(m, d.id), 0)
      saveLayout(
        noteSelfPin(placeIn(s.layout, shown, id, zone, index, maxId, order), selfDmId(), id)
      )
    },

    setDmList: patch => {
      const layout = get().layout
      saveLayout({ ...layout, dmList: { ...dmListPrefs(layout), ...patch } })
    },

    pinDm: id => saveLayout(noteSelfPin(pinIn(get().layout, id), selfDmId(), id)),
    unpinDm: id => saveLayout(noteSelfPin(unpinIn(get().layout, id), selfDmId(), id)),

    reloadLayout: () => {
      const { me, guest, layout: was } = get()
      if (!me && !guest) return
      const layout = readLayout(me?.username ?? null)
      set({ layout })
      if (me && dmAsk(layout) !== dmAsk(was)) void get().loadMoreDms()
    },

    noteEmoji: (base, picked) => saveEmoji(noteUse(get().emoji, base, picked, acct.time.now())),
    setSkinTone: tone => saveEmoji(setTone(get().emoji, tone)),
    reloadEmoji: () => {
      const username = get().me?.username
      if (username) set({ emoji: readEmoji(username) })
    },

    reloadForward: () => {
      const username = get().me?.username
      if (!username) return
      const clip = readForward(username)
      set(s =>
        forwardValue(clip) === forwardValue(s.forwardClip)
          ? {}
          : { forwardClip: clip, forwardShowSource: null }
      )
    },

    setThreadFollow: (key, follow, byDefault) =>
      saveNotify(setThreadFollow(get().notifyPrefs, key, follow, byDefault)),
    setNotifyLevel: (scope, level) => saveNotify(setLevel(get().notifyPrefs, scope, level)),
    setNotifySuppress: (server, which, on) =>
      saveNotify(setSuppress(get().notifyPrefs, server, which, on)),
    muteScope: (scope, until) => saveNotify(setMute(get().notifyPrefs, scope, until)),
    muteScopes: (scopes, until) =>
      saveNotify(
        scopes.reduce(
          (p, scope) =>
            until === null ? setMute(p, scope, null) : extendMute(p, scope, until, acct.time.now()),
          get().notifyPrefs
        )
      ),
    resetNotify: scope => saveNotify(resetScope(get().notifyPrefs, scope)),
    resetAllNotify: () => saveNotify(resetAllNotify(get().notifyPrefs)),
    setDesktopNotify: on => saveNotify(setDesktop(get().notifyPrefs, on)),
    setNotifyKind: (kind, on) => saveNotify(setKind(get().notifyPrefs, kind, on)),
    setQuietHours: quiet => saveNotify({ ...get().notifyPrefs, quietHours: quiet ?? undefined }),
    reloadNotify: () => {
      const owner = notifyOwner()
      if (owner !== undefined) useNotify(readNotify(owner))
    },
    pruneNotify: () => {
      saveNotify(get().notifyPrefs)
      armExpiry()
    },
    setTypingOn: saveTypingOn,
    setProfanityOn: saveProfanityOn,
    setShowSpoilers: saveShowSpoilers,
    reloadTyping: () => {
      const owner = notifyOwner()
      if (owner === undefined) return
      const on = readTyping(owner)
      if (on !== get().typingOn) set({ typingOn: on })
      if (!on) forgetTyping(true)
    },
    setAnim: saveAnim,
    reloadAnim: () => {
      const owner = notifyOwner()
      if (owner !== undefined) useAnim(readAnim(owner))
    },
  }

  return {
    actions,
    limitedAt: () => limitedAt,
    act,
    fail,
    toast,
    notify,
    systemNotice,
    alertUser,
    readCallRoute,
    readEmoji,
    readForward,
    readLayout,
    readNotify,
    readProfanity,
    readSpoilers,
    readTyping,
    readAnim,
    notifyOwner,
    useNotify,
    useProfanity,
    armExpiry,
    saveCallRoute,
    saveEmoji,
    saveForward,
    saveLayout,
    saveNotify,
    saveProfanityOn,
    saveShowSpoilers,
    saveTypingOn,
    saveAnim,
    forgetServerRules,
    selfDmId,
    pinSelf,
    forget,
  }
}
