'use client'

import { useEffect, useState } from 'react'
import { setSlowConfirm } from '../../lib/trust/checks'
import { slowTitle } from '../../lib/trust/view'
import { Button } from '../controls'
import { Stack } from '../layout'
import { Dialog, DialogActions } from '../ui'

interface Asked {
  ms: number
  host: string
  answer: (go: boolean) => void
}

// Asks before a check that would take more than 30 seconds on this device. Mounted once; while
// it is, long checks wait for the answer.
export function SlowCheckDialog() {
  const [asked, setAsked] = useState<Asked | null>(null)
  useEffect(() => {
    setSlowConfirm(
      (ms, host) =>
        new Promise<boolean>(resolve => {
          setAsked(before => {
            before?.answer(false)
            return { ms, host, answer: resolve }
          })
        })
    )
    return () => setSlowConfirm(null)
  }, [])
  if (!asked) return null
  const close = (go: boolean) => {
    asked.answer(go)
    setAsked(null)
  }
  return (
    <Dialog title="Continue the check?" onClose={() => close(false)} layer="confirm">
      <Stack gap="xl">
        <p className="text-sm text-on-surface-variant">{slowTitle(asked.ms)}</p>
        <DialogActions onCancel={() => close(false)} size="md" focus>
          <Button variant="filled" size="md" onClick={() => close(true)}>
            Continue
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}
