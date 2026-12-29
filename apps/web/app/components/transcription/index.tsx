'use client'

import { Captions } from 'lucide-react'
import { useCallback, useLayoutEffect, useRef, useState } from 'react'
import type { CallClaim } from '../../lib/client/calls'
import { client } from '../../lib/client/client'
import { useCallClaim } from '../../lib/client/react'
import { approvedTranscriber, type Plan } from '../../lib/transcription'
import { modelDownloads } from '../../lib/transcription/download'
import { Button } from '../controls'
import { TranscriptDialog } from './dialog'
import { useDownloading, useInstalled, useOptions } from './model'

export { TranscriptionSettings } from './settings'

interface ActionProps {
  source: Blob | string
  name?: string
  open?: boolean
  onClose?: () => void
}

export function TranscriptAction(props: ActionProps) {
  return props.open === false ? null : <Action key={props.open ? 'viewer' : 'button'} {...props} />
}

function Action({ source, name, open, onClose }: ActionProps) {
  const { plan } = useOptions()
  const [shown, setShown] = useState(open === true)
  return (
    <>
      {open === undefined && (
        <Button
          icon={Captions}
          aria-haspopup="dialog"
          onClick={e => {
            e.stopPropagation()
            if (!modelDownloads.reveal(plan)) setShown(true)
          }}
        >
          Transcribe
        </Button>
      )}
      {shown && (
        <TranscriptDialog
          source={source}
          name={name}
          onClose={() => {
            setShown(false)
            onClose?.()
          }}
        />
      )}
    </>
  )
}

interface Active {
  plan: Plan
  controller: AbortController
  transcribe: ReturnType<typeof approvedTranscriber>
}

// Switching which account is on screen can remount the playback owner.
// Keep a manual stop for the rest of this call with these preferences.
const stopped = new WeakMap<CallClaim, AbortSignal>()

// The live audio reader owns the call and each audible interval. Here a grant
// covers exactly one call and one version of the transcription settings.
export function useCaptionSession() {
  const claim = useCallClaim()
  const { account, plan } = useOptions()
  const { prefs } = plan
  const local = prefs.provider === 'local'
  const downloading = useDownloading(prefs.model)
  const installed = useInstalled(local && prefs.automatic ? prefs.model : null)
  const enabled =
    claim?.account === account &&
    local &&
    prefs.automatic &&
    installed === true &&
    !downloading &&
    stopped.get(claim) !== plan.signal
  const [pending, setPending] = useState<Plan | null>(null)
  const [active, setActive] = useState<Active | null>(null)
  const [error, setError] = useState<string | null>(null)
  const running = useRef<Active | null>(null)
  const clear = useCallback(() => {
    running.current?.controller.abort()
    running.current = null
    setActive(null)
    setPending(null)
    setError(null)
  }, [])

  const stop = useCallback(() => {
    if (claim?.current() && local && prefs.automatic) stopped.set(claim, plan.signal)
    clear()
  }, [claim, clear, local, plan, prefs])

  // An install in another account or view must not turn captions on mid-call.
  // A manual grant for this call still clears the stop below.
  useLayoutEffect(() => {
    if (
      claim?.account === account &&
      local &&
      prefs.automatic &&
      (downloading || installed === false)
    )
      stopped.set(claim, plan.signal)
  }, [account, claim, local, prefs.automatic, downloading, installed, plan])

  useLayoutEffect(() => {
    clear()
    const off = client.calls.subscribe(() => {
      if (!claim?.current()) clear()
    })
    plan.signal.addEventListener('abort', clear)
    window.addEventListener('pagehide', stop)
    return () => {
      off()
      plan.signal.removeEventListener('abort', clear)
      window.removeEventListener('pagehide', stop)
      running.current?.controller.abort()
      running.current = null
    }
  }, [claim, clear, plan, stop])

  const grant = useCallback(() => {
    if (plan.signal.aborted || running.current || !claim?.current() || claim.account !== account)
      return
    stopped.delete(claim)
    const controller = new AbortController()
    const transcribe = approvedTranscriber(plan, controller.signal)
    running.current = { plan, controller, transcribe }
    setActive(running.current)
    setPending(null)
  }, [account, claim, plan])

  const start = useCallback(() => {
    if (plan.signal.aborted || running.current || !claim?.current() || claim.account !== account)
      return
    if (modelDownloads.reveal(plan)) return
    if (enabled) grant()
    else if (!local && !prefs.endpoint)
      setError('Set a transcription endpoint in Accessibility first.')
    else setPending(plan)
  }, [account, claim, enabled, grant, local, plan, prefs])

  const transcribe = useCallback(
    async (samples: Float32Array, signal: AbortSignal) => {
      if (!active || active !== running.current || !claim?.current())
        throw new DOMException('Captions stopped.', 'AbortError')
      return active.transcribe(samples, signal)
    },
    [active, claim]
  )

  return {
    active: active?.plan === plan && !active.controller.signal.aborted,
    enabled,
    busy: pending === plan && !(local && downloading),
    error,
    start,
    stop,
    transcribe,
    dialog: pending === plan ? <TranscriptDialog onReady={grant} onClose={stop} /> : null,
  }
}
