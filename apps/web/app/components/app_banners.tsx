'use client'

import { useEffect, useState, useSyncExternalStore } from 'react'
import { EyeOff, WifiOff } from 'lucide-react'
import { useStore as useBoundStore } from 'zustand'
import { OFFLINE_AFTER_MS } from '../lib/banners'
import { client } from '../lib/client/client'
import { useAccount, useStore } from '../lib/client/react'
import { setupRequired } from '../lib/identity/protections'
import { Banner, BannerAction } from './banner'
import { ViewActorTag } from './view_actor'

// The account's connection to its instance, once it has been down a while: the app keeps
// trying, and Try again tries at once.
export function ConnectionBanner() {
  const account = useAccount()
  // Required setup deliberately stops the hosted socket. Local P2P stays connected.
  const down = useStore(
    s => s.me !== null && !s.guest && !setupRequired(s.me) && s.wsStatus !== 'green'
  )
  const [late, setLate] = useState(false)
  useEffect(() => {
    if (!down) {
      setLate(false)
      return
    }
    return account.time.after(OFFLINE_AFTER_MS, () => setLate(true))
  }, [account, down])
  if (!down || !late) return null
  return (
    <Banner
      tone="notice"
      icon={WifiOff}
      data={{ 'data-connection-lost': '' }}
      actor={<ViewActorTag />}
      actions={
        <BannerAction onClick={() => account.conn.ws.ensureConnected()}>Try again</BannerAction>
      }
    >
      Connection lost. Reconnecting...
    </Banner>
  )
}

// Streamer mode, while it is on: it hides names on every screen until they are pointed at.
export function StreamerBanner() {
  const shown = useSyncExternalStore(client.subscribe, client.shown, () => null)
  if (!shown) return null
  return <StreamerOn account={shown} />
}

function StreamerOn({ account }: { account: ReturnType<typeof client.shown> }) {
  const on = useBoundStore(account.store, s => s.streamer)
  if (!on) return null
  return (
    <Banner
      tone="neutral"
      icon={EyeOff}
      data={{ 'data-streamer-banner': '' }}
      actions={
        <BannerAction onClick={() => client.device.setStreamer(false)}>Turn off</BannerAction>
      }
    >
      Streamer mode is on. Names stay hidden until you point at them.
    </Banner>
  )
}
