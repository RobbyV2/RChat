'use client'

import { useEffect, useSyncExternalStore } from 'react'
import {
  followCapture,
  onProgramsSaved,
  pollPrograms,
  recordScan,
  watchFollowCapture,
} from '../lib/capture_watch'
import { client } from '../lib/client/client'
import { desktopInfo, inShell, shell } from '../lib/platform/desktop'
import { time } from '../lib/platform/time'

export function useCaptureWatch() {
  const on = useSyncExternalStore(watchFollowCapture, followCapture.read, () => false)
  useEffect(() => {
    if (!on || !desktopInfo() || !inShell()) return
    const poll = pollPrograms(time(), shell.captureRunning, client.device, recordScan)
    const off = onProgramsSaved(poll.refresh)
    return () => {
      off()
      poll.stop()
      recordScan(false)
    }
  }, [on])
}
