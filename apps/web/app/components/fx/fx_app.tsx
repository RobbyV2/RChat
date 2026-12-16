'use client'

import {
  useCallback,
  useEffect,
  useMemo,
  useSyncExternalStore,
  type ReactNode,
  type RefObject,
} from 'react'
import { useStore } from 'zustand'
import type { AccountSession } from '../../lib/client/session'
import { accountPolicy } from '../../lib/fx/access'
import { fxConfig } from '../../lib/fx/config_target'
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
  // The anniversary needs the day the account was made, which only its own profile says.
  const username = useStore(account.store, s => (s.guest ? null : (s.me?.username ?? null)))
  const made = useStore(account.store, s => s.madeAt)
  useEffect(() => {
    if (tab && username !== null) void account.store.getState().loadMadeAt()
  }, [account, tab, username])
  const createdAt = made && made.who === username ? made.at : null
  const openSettings = useCallback(
    () => account.store.getState().openDialog({ kind: 'settings', section: 'general' }),
    [account]
  )
  useEffect(() => {
    if (!tab) return
    return fxConfig.bind({
      importFun: value => tab.scope()?.profile.importShared(value) ?? false,
      importStyle: value => tab.style.importShared(value),
    })
  }, [tab])
  return (
    <FxProvider tab={tab} account={account} policy={policy} createdAt={createdAt}>
      <FxShell root={PAGE} projects={PROJECTS} openSettings={openSettings}>
        {children}
        <StyleToast />
      </FxShell>
    </FxProvider>
  )
}
