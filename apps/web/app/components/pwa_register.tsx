'use client'

import { Button, IconButton } from './controls'
import { useEffect, useSyncExternalStore } from 'react'
import { Download } from 'lucide-react'
import { shellInfo } from '../lib/platform'
import { cliWeb } from '../lib/platform/web_storage'
import { trackUpdates } from '../lib/pwa_update'

interface InstallPromptEvent extends Event {
  prompt: () => Promise<void>
}

type Offer = InstallPromptEvent | 'ios' | null
let deferred: Offer = null
const listeners = new Set<() => void>()
const setDeferred = (e: Offer) => {
  if (deferred === e) return
  deferred = e
  listeners.forEach(l => l())
}
const subscribe = (l: () => void) => {
  listeners.add(l)
  return () => {
    listeners.delete(l)
  }
}

// A native webview can report the same user agent and display mode as a browser tab.
// The shell and CLI mark the document before any client components mount.
export function watchInstallOffer() {
  if (shellInfo() || cliWeb() || window.self !== window.top) return
  const mode = window.matchMedia(
    '(display-mode: standalone), (display-mode: window-controls-overlay)'
  )
  const nav = navigator as Navigator & { standalone?: boolean }
  const ios =
    /iPhone|iPad|iPod/i.test(nav.userAgent) ||
    (/Macintosh/.test(nav.userAgent) && nav.maxTouchPoints > 1)
  const installed = () => {
    setDeferred(null)
    window.removeEventListener('beforeinstallprompt', onPrompt)
  }
  const onPrompt = (e: Event) => {
    if (mode.matches || nav.standalone || typeof (e as InstallPromptEvent).prompt !== 'function')
      return
    e.preventDefault()
    setDeferred(e as InstallPromptEvent)
  }
  if (mode.matches || nav.standalone) return
  if (ios && (/Safari\//.test(nav.userAgent) || nav.standalone === false)) setDeferred('ios')
  window.addEventListener('beforeinstallprompt', onPrompt)
  window.addEventListener('appinstalled', installed)
  mode.addEventListener('change', installed)
  return () => {
    installed()
    mode.removeEventListener('change', installed)
    window.removeEventListener('appinstalled', installed)
  }
}

const trackUpdate = (reg: ServiceWorkerRegistration) =>
  trackUpdates(
    reg,
    () => navigator.serviceWorker.controller !== null,
    () => window.location.reload()
  )

export function InstallButton({ compact = false }: { compact?: boolean }) {
  const prompt = useSyncExternalStore(
    subscribe,
    () => deferred,
    () => null
  )
  if (!prompt) return null
  if (prompt === 'ios')
    return compact ? null : (
      <p className="text-center text-xs text-on-surface-variant">
        Install RChat: tap Share, then Add to Home Screen.
      </p>
    )
  const install = () => {
    void prompt.prompt().catch(() => undefined)
    setDeferred(null)
  }
  return compact ? (
    <IconButton icon={Download} label="Install app" size="lg" onClick={install} />
  ) : (
    <Button icon={Download} place="self-center" onClick={install}>
      Install app
    </Button>
  )
}

export default function PwaRegister() {
  useEffect(watchInstallOffer, [])
  useEffect(() => {
    if (shellInfo() || cliWeb()) return
    if (process.env.NODE_ENV === 'production' && 'serviceWorker' in navigator) {
      navigator.serviceWorker
        .register('/sw.js')
        .then(reg => {
          trackUpdate(reg)
          void reg.update()
        })
        .catch(() => undefined)
    }
  }, [])
  return null
}
