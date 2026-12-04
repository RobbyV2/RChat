'use client'

import { useEffect, useSyncExternalStore } from 'react'
import {
  CAPTURE_POLL_MS,
  NOT_WATCHING,
  afterLook,
  followCapture,
  watchFollowCapture,
} from '../lib/capture_watch'
import { client } from '../lib/client/client'
import { desktopInfo, inShell, shell } from '../lib/platform/desktop'
import { time } from '../lib/platform/time'

// In the desktop app, while the device asks for it: streamer mode follows OBS and XSplit,
// looked for every ten seconds. Nothing is looked for otherwise.
export function useCaptureWatch() {
  const on = useSyncExternalStore(
    watchFollowCapture,
    () => followCapture.read(),
    () => false
  )
  useEffect(() => {
    if (!on || !desktopInfo() || !inShell()) return
    let state = NOT_WATCHING
    let stopped = false
    let cancel = () => {}
    const look = async () => {
      const running = await shell.captureRunning().catch(() => false)
      if (stopped) return
      const next = afterLook(state, running, client.device.streamer)
      state = next.state
      if (next.set !== null) client.device.setStreamer(next.set)
      cancel = time().after(CAPTURE_POLL_MS, () => void look())
    }
    void look()
    return () => {
      stopped = true
      cancel()
    }
  }, [on])
}
