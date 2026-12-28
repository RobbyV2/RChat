'use client'

import { useEffect } from 'react'
import { accountHistoryState } from '../lib/client/account_paths'
import { client } from '../lib/client/client'
import type { AccountSession } from '../lib/client/session'
import { topLayer } from '../lib/layer_focus'
import { watchBackSwipes } from '../lib/phone_swipe'
import { inShell, mobileOs } from '../lib/platform'
import { onBack, pressEscape } from '../lib/platform/mobile'
import { time } from '../lib/platform/time'

const LAYERS =
  'dialog[open], [role="dialog"], [role="menu"], [role="listbox"], [data-popover], [data-drawer]'

const openLayers = (account: AccountSession) => {
  const s = account.store.getState()
  const flags = [s.contextMenu, s.confirm, s.activeDialog, s.profile, s.invite, s.panel]
  const marks = flags.map(f => (f === null || f === undefined ? '0' : '1')).join('')
  const count = document.querySelectorAll(LAYERS).length
  return marks.includes('1') || count > 0 ? `${marks}:${count}` : ''
}

const frames = () => new Promise<void>(resolve => time().frame(() => time().frame(() => resolve())))

let nativeBack = 0

export function handleAndroidBack(canGoBack: boolean, active: () => boolean, exit: () => void) {
  nativeBack++
  const shown = client.shown()
  const owner = client.overlayOwner() ?? shown
  const shownMark = shown.lifetime.sessionMark()
  const ownerMark = owner.lifetime.sessionMark()
  const current = () =>
    active() &&
    client.shown() === shown &&
    shown.lifetime.sessionMark() === shownMark &&
    client.live().includes(owner) &&
    owner.lifetime.sessionMark() === ownerMark
  return onBack({
    open: () => openLayers(owner),
    escape: dismissLayer,
    settle: frames,
    canGoBack,
    back: () => {
      if (current()) window.history.back()
    },
    exit: () => {
      if (current()) exit()
    },
  })
}

const dismissLayer = () => {
  const layer = topLayer()
  if (layer && layer instanceof HTMLDialogElement)
    return !layer.dispatchEvent(new Event('cancel', { cancelable: true }))
  return pressEscape(window)
}

const historyBack = () => window.history.back()

function swipeLayer(home: boolean) {
  const layer = topLayer()
  if (layer || !home) return layer
  // The peer letter reader and composer are inline drawers with their own Escape handlers.
  return Array.from(document.querySelectorAll('[data-drawer]')).find(
    el => el.getClientRects().length
  )
}

// A swipe gets exactly one action. Even when Escape just clears a search, opens a
// confirmation or is refused by a busy dialog, the page underneath must stay put.
function swipeAction(account: AccountSession, home: boolean, layer: Element | undefined) {
  const state = account.store.getState()
  if (!client.ownsHistoryEntry(account) || client.calls.expandedCall()) return null
  if (layer) return dismissLayer
  if (state.invite) return state.closeInvite
  if (state.configLink) return state.closeConfigLink
  if (state.profilePostLink) return state.closeProfilePost
  if (home) {
    if (state.selection || state.editing) return null
    const peer = account.identities.coversView() ? account.identities.viewed() : null
    const local = peer?.useP2p.getState()
    if (local?.editing) return null
    if (peer && local?.panel === 'thread') return peer.p2pThread.close
    if (peer && local?.panel === 'search') return peer.p2pSearch.close
    if (state.panel) return dismissLayer
    if (peer && local?.home && local.chat && !local.dmList) return peer.p2pDm.closeDm
    if (peer) return peer.p2p.closeHome
  }

  // History.length includes other sites and forward entries. Only traverse the
  // current document. Older browsers need an explicit account-owned entry.
  const nav = window.navigation
  if (nav?.currentEntry)
    return nav.entries()[nav.currentEntry.index - 1]?.sameDocument ? historyBack : null
  const entry = window.history.state
  if (entry?.rchatBack === true || entry?.rchatPhone || entry?.rchatLetterPane?.depth > 0) {
    const owner = accountHistoryState(account, null)
    return owner && entry.acct === owner.acct && entry.rchatOrigin === owner.rchatOrigin
      ? historyBack
      : null
  }
  return null
}

export function beginPhoneBack(account: AccountSession, home: boolean) {
  const layer = swipeLayer(home)
  const action = swipeAction(account, home, layer)
  if (!action) return null
  const session = account.lifetime.sessionMark()
  const entry = window.history.state
  const native = nativeBack
  return () => {
    if (
      native === nativeBack &&
      session === account.lifetime.sessionMark() &&
      layer === swipeLayer(home) &&
      entry === window.history.state &&
      action === swipeAction(account, home, layer)
    )
      action()
  }
}

export function usePhoneBack(account: AccountSession, enabled: boolean, home: boolean) {
  useEffect(() => {
    if (!enabled) return
    return watchBackSwipes(() => beginPhoneBack(account, home))
  }, [account, enabled, home])
}

// Android's back button, inside the mobile app only: closes what is open, then walks back.
export default function MobileBridge() {
  useEffect(() => {
    if (!inShell() || mobileOs() !== 'android') return
    let live = true
    const app = import('@tauri-apps/api/app')
    const off = app.then(({ onBackButtonPress, exit }) =>
      onBackButtonPress(({ canGoBack }) => {
        if (!live) return
        void handleAndroidBack(
          canGoBack,
          () => live,
          () => void exit(0).catch(() => {})
        )
      })
    )
    return () => {
      live = false
      void off.then(
        listener => listener.unregister(),
        () => {}
      )
    }
  }, [])
  return null
}
