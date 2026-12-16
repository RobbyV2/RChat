'use client'

import { useCallback, useMemo, useSyncExternalStore, type ReactNode, type RefObject } from 'react'
import type { AccountSession } from '../../lib/client/session'
import { accountPolicy } from '../../lib/fx/access'
import PROJECTS from '../../lib/fx/credits.json'
import { createFxTab, type FxTab } from '../../lib/fx/tab'
import { ToastRegion } from '../toast_region'
import { FxProvider, useFx } from './fx_layer'
import { FxShell } from './fx_shell'
import { StyleNotice } from './style_settings'

let shared: FxTab | null = null
const tabNow = () => (shared ??= createFxTab())
const never = () => () => {}
const none = () => null

// Whole-page turns rotate the body, so no wrapper joins the layout.
const PAGE: RefObject<HTMLElement | null> = {
  get current() {
    return typeof document === 'undefined' ? null : document.body
  },
}

function StyleToast() {
  const fx = useFx()
  if (!fx?.tab.style.read().occasion) return null
  return (
    <ToastRegion kind="actions">
      <StyleNotice />
    </ToastRegion>
  )
}

// One effects tab for the page, bound to the account on screen. A server render has none.
export function FxApp({ account, children }: { account: AccountSession; children: ReactNode }) {
  const tab = useSyncExternalStore(never, tabNow, none)
  const policy = useMemo(
    () =>
      accountPolicy(account, {
        get: () => account.store.getState().settingsLoaded,
        subscribe: account.store.subscribe,
      }),
    [account]
  )
  const openSettings = useCallback(
    () => account.store.getState().openDialog({ kind: 'settings', section: 'general' }),
    [account]
  )
  return (
    <FxProvider tab={tab} account={account} policy={policy}>
      <FxShell root={PAGE} projects={PROJECTS} openSettings={openSettings}>
        {children}
        <StyleToast />
      </FxShell>
    </FxProvider>
  )
}
