import { createSavedSession } from './saved_session'
import { allowsAccountOrigin, visibleBook, watchHostedPolicy } from './hosted_policy'
import { AccountManager } from './account_manager'
import { viewPath, type Nav } from '../view'
import { accountHistoryState, routeOwnerFor } from './account_paths'
import { createBookStore } from './book_store'
import { createPaletteControls } from './palette_ui'
import { createActionToasts } from './action_toasts'
import { CallGuard, claimApp } from './calls'
import { createInstanceRegistry } from './instance_registry'
import { createIntroduction } from './introduction'
import { ownInstance, readLocal, writeLocal } from '../instances'
import type { Theme } from '../types'
import type { AvatarMode } from '../avatar_setting'
import { AVATARS_KEY, AVATAR_MOTION_KEY, STREAMER_KEY, THEME_KEY, showTheme } from '../theme/device'
import { applyActiveTheme } from '../theme/library'
import { DEFAULT_THEME } from '../theme/defaults'
import { parseAnimateMode, type AnimateMode } from '../avatar_motion'
import type { AccountId, AccountSession } from './session'

interface Appearance {
  theme: Theme
  streamer: boolean
  avatarMode: AvatarMode
  animateMode: AnimateMode
}

const keepChoice = (key: string, value: string) => {
  if (readLocal(key) !== value) writeLocal(key, value)
}

const closed = {
  contextMenu: null,
  reactPicker: null,
  profile: null,
  activeDialog: null,
  confirm: null,
}
const overlays = Object.keys(closed) as (keyof typeof closed)[]

function loadHome(): AccountSession {
  // Load the store on first use when a caller only imports the client.
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const { getHomeSession } = require('../store') as typeof import('../store')
  return getHomeSession()
}

function createClient() {
  let foreground: AccountSession | null = null
  let noticeOwner: AccountSession | null = null
  let shownVersion = 0
  let pageBlocked = false
  let actorSelection = 0
  let nextKey = 0
  let live: readonly AccountSession[] = []
  const calls = new CallGuard()
  const books = createBookStore(visibleBook)
  const instances = createInstanceRegistry(books.book.getState())
  const listeners = new Set<() => void>()
  const subscriptions = new Map<AccountSession, () => void>()

  function publish(next: readonly AccountSession[]) {
    live = next
    for (const listener of listeners) listener()
  }

  const hasOverlay = (session: AccountSession) => {
    const state = session.store.getState()
    return overlays.some(key => state[key] !== null)
  }

  function claim(owner: AccountSession) {
    for (const other of live) {
      if (other !== owner && hasOverlay(other)) other.store.setState(closed)
    }
  }

  // A sign-out can replace the AccountSession while the old registration is finishing.
  const pushLocks = new Map<string, Promise<unknown>>()
  const device = {
    introduction: createIntroduction(),
    withPushLock<T>(key: string, perform: () => Promise<T>) {
      let locks: LockManager | undefined
      try {
        locks = typeof navigator === 'undefined' ? undefined : navigator.locks
      } catch {
        // Restricted browser contexts may deny access to Web Locks.
      }
      if (locks) return locks.request(key, perform)
      const run = (pushLocks.get(key) ?? Promise.resolve()).then(perform, perform)
      pushLocks.set(key, run)
      return run.finally(() => {
        if (pushLocks.get(key) === run) pushLocks.delete(key)
      })
    },
    theme: DEFAULT_THEME as Theme,
    streamer: false,
    streamerRevision: 0,
    avatarMode: 'pictures' as AvatarMode,
    animateMode: parseAnimateMode(null),
    // A restore changes this tab without writing back to storage. Batch the startup
    // snapshot so each account observes at most one change.
    applyAppearance(next: Partial<Appearance>, explicit = false) {
      if (next.streamer !== undefined) {
        // An explicit choice takes precedence over capture detection even when unchanged.
        if (explicit || next.streamer !== device.streamer) device.streamerRevision++
        if (typeof document !== 'undefined')
          document.body.classList.toggle('streamer-mode', next.streamer)
      }
      Object.assign(device, next)
      if (next.theme !== undefined) {
        showTheme(next.theme)
        applyActiveTheme(next.theme)
      }
      const keys = Object.keys(next) as (keyof Appearance)[]
      for (const { store } of live) {
        const state = store.getState()
        if (keys.some(key => state[key] !== next[key])) store.setState(next)
      }
    },
    setTheme(theme: Theme) {
      keepChoice(THEME_KEY, theme)
      device.applyAppearance({ theme })
    },
    setStreamer(streamer: boolean) {
      keepChoice(STREAMER_KEY, streamer ? '1' : '0')
      device.applyAppearance({ streamer }, true)
    },
    setAvatarMode(avatarMode: AvatarMode) {
      keepChoice(AVATARS_KEY, avatarMode)
      device.applyAppearance({ avatarMode })
    },
    setAnimateMode(animateMode: AnimateMode) {
      keepChoice(AVATAR_MOTION_KEY, animateMode)
      device.applyAppearance({ animateMode })
    },
  }

  const accounts = new AccountManager({
    book: books.book.getState,
    shown: (): AccountSession => client.shown(),
    live: () => live,
    protected: () => calls.current()?.account,
    protectedIdentity: () => claimApp(calls.current())?.localId,
    watch: fn => {
      const off = books.book.subscribe(fn)
      const offCalls = calls.subscribe(fn)
      return () => {
        off()
        offCalls()
      }
    },
    publish: () => publish([...live]),
  })
  watchHostedPolicy(() => {
    books.refreshBook()
    const selected = foreground ?? live.find(a => a.isHome)
    if (selected && !allowsAccountOrigin(selected.conn.origin)) {
      pageBlocked = true
      foreground =
        live.find(a => allowsAccountOrigin(a.conn.origin)) ??
        createSavedSession(ownInstance()!.origin)
    }
    for (const account of [...live]) {
      if (allowsAccountOrigin(account.conn.origin)) continue
      account.store.setSocket(false)
      account.tabLock.stop()
      account.deliveryLock.stop()
      account.store.dispose()
    }
    if (!allowsAccountOrigin(instances.home.origin)) instances.setHome(ownInstance()!.origin, null)
    accounts.schedule()
    publish([...live])
  })
  return {
    ...books,
    accounts,
    calls,
    homeInstance: () => instances.home,
    selectHome: instances.selectHome.bind(instances),
    palette: createPaletteControls(),
    toasts: createActionToasts(),
    device,
    shown: loadHome,
    shownVersion: () => shownVersion,
    bindHome(home: () => AccountSession) {
      this.shown = () => foreground ?? home()
    },
    canWritePage(account: AccountSession) {
      return allowsAccountOrigin(account.conn.origin) && !pageBlocked && this.shown() === account
    },
    ownsHistoryEntry(account: AccountSession) {
      return this.canWritePage(account) && noticeOwner !== account
    },
    noticePending(account: AccountSession) {
      return noticeOwner === account
    },
    commitNotice(account: AccountSession) {
      if (noticeOwner !== account) return
      noticeOwner = null
      publish([...live])
    },
    actorSelectionMark: () => actorSelection,
    cancelActorSelection: () => ++actorSelection,
    blockPage() {
      actorSelection++
      noticeOwner?.store.cancelNavigation()
      noticeOwner = null
      pageBlocked = true
    },
    show(account: AccountSession, nav: Nav | 'notice' = 'push') {
      if (!allowsAccountOrigin(account.conn.origin) || !subscriptions.has(account)) return false
      actorSelection++
      const wasPending = noticeOwner !== null
      noticeOwner?.store.cancelNavigation()
      noticeOwner = nav === 'notice' ? account : null
      const changed = this.shown() !== account
      pageBlocked = false
      if (changed) shownVersion++
      foreground = account
      if (nav !== 'notice' && nav !== 'none' && typeof window !== 'undefined') {
        const current = account.store.getState()
        const path = viewPath(current.view, routeOwnerFor(account), current)
        if (changed || wasPending || window.location.pathname !== path) {
          const state = accountHistoryState(account, null)
          if (nav === 'push') window.history.pushState(state, '', path)
          else window.history.replaceState(state, '', path)
        }
      }
      if (changed) accounts.reconcile()
      if (changed || wasPending) publish([...live])
      return true
    },
    live: () => live,
    overlayOwner: () => live.find(hasOverlay),
    subscribe(listener: () => void) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
    nextSessionKey: (): number => ++nextKey,
    attach(account: AccountSession) {
      let origin = account.conn.origin
      subscriptions.set(
        account,
        account.store.subscribe((state, previous) => {
          if (
            state.me !== previous.me ||
            state.guest !== previous.guest ||
            state.token !== previous.token
          )
            accounts.schedule()
          if (origin !== account.conn.origin) {
            origin = account.conn.origin
            publish([...live])
          }
          if (overlays.some(key => state[key] !== null && state[key] !== previous[key]))
            claim(account)
        })
      )
      publish([...live, account])
      accounts.schedule()
    },
    detach(account: AccountSession) {
      if (!subscriptions.has(account)) return
      calls.end(account)
      subscriptions.get(account)?.()
      subscriptions.delete(account)
      if (noticeOwner === account) noticeOwner = null
      if (foreground === account) foreground = null
      publish(live.filter(session => session !== account))
      accounts.schedule()
    },
    claimOverlay(id: AccountId) {
      const owner = live.find(account => account.id === id)
      if (owner) claim(owner)
    },
  }
}

export const client = createClient()

export function shownMenu() {
  if (client.shown === loadHome)
    throw new Error('The store is not bound yet: import store.ts first')
  return client.shown().store.menu
}
