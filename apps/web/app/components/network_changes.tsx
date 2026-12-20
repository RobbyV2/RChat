'use client'

import { useEffect, useState, useSyncExternalStore } from 'react'
import { useStore } from 'zustand'
import { useLive } from '../lib/place/react'
import { Globe } from 'lucide-react'
import { client } from '../lib/client/client'
import { AccountProvider } from '../lib/client/react'
import { inShell } from '../lib/platform/desktop'
import { network } from '../lib/platform/network'
import { networkIssue, showNetwork, syncNetwork } from '../lib/platform/network_status'
import { NetworkBanner } from './network_banner'
import { DeviceProxy } from './network_editor'
import { SettingsPage } from './settings_page'
import { BannerStack } from './banner'
import { webProxy } from '../lib/net/browser'

// A different tab may still be using a direct call or file connection.
export function NetworkChanges() {
  const [shell, setShell] = useState(false)
  useEffect(() => {
    if (inShell()) {
      setShell(true)
      let active = true
      let epoch = 0
      const read = () => {
        const current = ++epoch
        void network.state().then(
          state => {
            if (active && current === epoch) syncNetwork(state)
          },
          () => {
            if (active && current === epoch) showNetwork({ kind: 'held', why: 'unreadable' })
          }
        )
      }
      const stop = network.listen(event => {
        if (!active) return
        if (event.kind === 'changed') return read()
        if (event.kind === 'reroute') {
          for (const account of client.live()) {
            account.conn.ws.stop()
            client.calls.end(account)
            account.rtc.leave()
            account.files.dispose()
            account.identities.dispose()
            account.ice.stop()
          }
          return
        }
        showNetwork(event)
      })
      read()
      return () => {
        active = false
        void stop.then(
          off => off(),
          () => {}
        )
      }
    }
    const initial = webProxy.read()
    const sync = () => {
      if (initial !== webProxy.read()) window.location.reload()
    }
    const changed = (event: StorageEvent) => {
      if (event.key === webProxy.key() || event.key === null) sync()
    }
    window.addEventListener('storage', changed)
    window.addEventListener('pageshow', sync)
    return () => {
      window.removeEventListener('storage', changed)
      window.removeEventListener('pageshow', sync)
    }
  }, [])
  return shell ? <BeforeSignIn /> : null
}

// A paused or broken proxy must be recoverable before bootstrap or login.
function BeforeSignIn() {
  const account = useSyncExternalStore(client.subscribe, client.shown, client.shown)
  const signedIn = useStore(account.store, s => !!s.me || s.guest)
  const issue = useLive(networkIssue)
  const [open, setOpen] = useState(false)
  if (signedIn || (!issue && !open)) return null
  return (
    <AccountProvider session={account}>
      <div className="banner-stack">
        <BannerStack>
          <NetworkBanner recover={() => setOpen(true)} />
        </BannerStack>
      </div>
      {open && (
        <SettingsPage
          title="Network settings"
          active="network"
          onSection={() => {}}
          onClose={() => setOpen(false)}
          search={false}
          sections={[
            { id: 'network', label: 'Network', icon: Globe, render: () => <DeviceProxy /> },
          ]}
        />
      )}
    </AccountProvider>
  )
}
