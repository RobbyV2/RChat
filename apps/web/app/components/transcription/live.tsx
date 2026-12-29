'use client'

import { Captions, CloudUpload, X } from 'lucide-react'
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { useStore } from 'zustand'
import { createStore, type StoreApi } from 'zustand/vanilla'
import type { CallClaim } from '../../lib/client/calls'
import { client } from '../../lib/client/client'
import { useCallClaim } from '../../lib/client/react'
import type { Cancel } from '../../lib/clock'
import type { NameValue } from '../../lib/names'
import type { Call } from '../../lib/place/call'
import type { Stage } from '../../lib/place/stage'
import type { RemoteVoiceSeat } from '../../lib/remote/voice'
import { LiveAudio } from '../../lib/transcription/live'
import { captionFeed, captionStage, remoteCaptionFeed } from '../../lib/transcription/live_call'
import { CallButton, IconButton, LinkButton } from '../controls'
import { Covered } from '../covered'
import { FirstLine, Row, Surface } from '../layout'
import { Name } from '../name'
import { CaptionInput } from '../voice_playback'
import { useCaptionSession } from './index'
import { EphemeralText } from './text'
import { useOptions } from './model'

interface View {
  active: boolean
  busy: boolean
  paused: boolean
  error: string | null
  line: { speaker: NameValue; text: string } | null
  start: () => void
  stop: () => void
  stages: number
}

// The stage, expanded call and dock share the one listener mounted beside
// playback. A new claim, even for the same DM, needs its own consent.
const views = new WeakMap<CallClaim, { id: number; view: StoreApi<View> }>()
let serial = 0
export function callCaptions(claim: CallClaim) {
  let panel = views.get(claim)
  if (!panel) {
    const view = createStore<View>(() => ({
      active: false,
      busy: false,
      paused: false,
      error: null,
      line: null,
      start: () => {},
      stop: () => {},
      stages: 0,
    }))
    panel = { id: ++serial, view }
    views.set(claim, panel)
  }
  return panel
}

type CaptionProps = {
  claim: CallClaim
  deafened: boolean
  children: ReactNode
} & (
  { call: Call; seat?: never; host?: never } | { call?: never; seat: RemoteVoiceSeat; host: string }
)

export function CallCaptions({ claim, call, seat, host, deafened, children }: CaptionProps) {
  const { view } = callCaptions(claim)
  const session = useCaptionSession()
  const { enabled, active, busy, error } = session
  const latest = useRef(session)
  const [input, setInput] = useState<LiveAudio | null>(null)
  const [failure, setFailure] = useState<string | null>(null)
  const [mark] = useState(() => claim.account.lifetime.sessionMark())
  useLayoutEffect(() => {
    latest.current = session
  })
  useLayoutEffect(() => {
    const start = () => {
      if (!claim.current() || mark.aborted) return
      setFailure(null)
      latest.current.start()
    }
    const stop = () => {
      input?.close()
      setFailure(null)
      latest.current.stop()
    }
    view.setState({ active, busy, error: error ?? failure, paused: deafened, start, stop })
  }, [active, busy, claim, deafened, error, failure, input, mark, view])
  useLayoutEffect(
    () => () => view.setState({ ...view.getInitialState(), stages: view.getState().stages }),
    [view]
  )
  // Only a cached, explicitly enabled local model supplies this preference.
  // Stopping by hand must persist for the rest of this call.
  useEffect(() => {
    if (!enabled) return
    let cancelled = false
    queueMicrotask(() => {
      if (!cancelled && latest.current.enabled) view.getState().start()
    })
    return () => {
      cancelled = true
    }
  }, [enabled, view])
  useLayoutEffect(() => {
    if (!active || deafened || !claim.current() || mark.aborted) return
    const feed = call ? captionFeed(claim, call) : remoteCaptionFeed(claim, seat, host)
    if (!feed) return
    const { time } = claim.account
    let clear: Cancel | undefined
    const audio = new LiveAudio({
      time,
      allowed: source => !mark.aborted && feed.allowed(source),
      transcribe: (samples, signal) => latest.current.transcribe(samples, signal),
      show: (who, text) => {
        view.setState({ line: { speaker: feed.speaker(who), text } })
        clear?.()
        clear = time.after(10_000, () => view.setState({ line: null }))
      },
      failed: message => {
        latest.current.stop()
        setFailure(message)
      },
    })
    setInput(audio)
    const off = feed.subscribe(audio.refresh)
    const leave = client.calls.subscribe(() => {
      if (!claim.current()) audio.close()
    })
    mark.addEventListener('abort', audio.close)
    return () => {
      mark.removeEventListener('abort', audio.close)
      leave()
      off()
      clear?.()
      audio.close()
      setInput(null)
      view.setState({ line: null })
    }
  }, [active, call, claim, deafened, host, mark, seat, view])
  return (
    <CaptionInput.Provider value={input}>
      {children}
      {session.dialog}
    </CaptionInput.Provider>
  )
}

export function CaptionButton({ claim, large }: { claim: CallClaim; large: boolean }) {
  const { active, busy, paused, start, stop } = useStore(callCaptions(claim).view)
  const on = active || busy
  return (
    <CallButton
      icon={Captions}
      tone={on ? 'on' : 'idle'}
      label={
        active ? 'Turn off live captions' : busy ? 'Cancel live captions' : 'Turn on live captions'
      }
      pressed={on}
      disabled={paused && !on}
      onClick={on ? stop : start}
      size={large ? 'lg' : 'bar'}
    />
  )
}

export function StageCaptions({ stage }: { stage: Stage }) {
  const claim = useCallClaim()
  return claim && captionStage(claim) === stage ? <CaptionLine claim={claim} /> : null
}

function Speech({ line }: { line: View['line'] }) {
  const { plan } = useOptions()
  const remote = plan.prefs.provider === 'remote'
  return (
    <Row gap="xs" align="start" justify={line ? 'start' : 'center'} text={line ? undefined : 'sm'}>
      {remote ? (
        <FirstLine>
          <span
            role="img"
            aria-label="Using an external transcription service"
            title="Using an external transcription service"
            className="text-primary"
          >
            <CloudUpload size={16} aria-hidden />
          </span>
        </FirstLine>
      ) : (
        !line && (
          <FirstLine>
            <Captions size={16} aria-hidden />
          </FirstLine>
        )
      )}
      {line ? (
        <Covered what="preview" as="p" place="min-w-0" look="wrap-anywhere">
          <Name of={line.speaker} look="font-semibold text-primary" /> ·{' '}
          <bdi dir="auto">
            <EphemeralText text={line.text} />
          </bdi>
        </Covered>
      ) : (
        <span className="min-w-0 wrap-anywhere text-on-surface-variant">
          {remote ? 'External captions on' : 'Listening for speech…'}
        </span>
      )}
    </Row>
  )
}

export function CaptionLine({ claim, dock = false }: { claim: CallClaim; dock?: boolean }) {
  const { view } = callCaptions(claim)
  const { active, busy, paused, error, line, start, stop, stages } = useStore(view)
  // Avoid two live regions announcing each phrase when the stage is visible.
  useLayoutEffect(() => {
    if (dock) return
    view.setState(s => ({ stages: s.stages + 1 }))
    return () => view.setState(s => ({ stages: s.stages - 1 }))
  }, [dock, view])
  if ((dock && stages) || (!active && !busy && !error)) return null
  return (
    <Surface
      role="status"
      aria-label="Live captions"
      aria-atomic
      pad={dock ? 'sm' : 'md'}
      inset="bar"
      tone={error ? 'error' : 'high'}
      radius="lg"
      text={dock ? 'sm' : 'base'}
      place="max-h-24 w-full max-w-prose shrink-0 self-center overflow-y-auto"
    >
      {error ? (
        <Row gap="xs" wrap>
          <span className="min-w-0 grow basis-40 wrap-anywhere">{error}</span>
          <Row gap="xs" place="ml-auto">
            <LinkButton onClick={start}>Retry</LinkButton>
            <IconButton icon={X} label="Dismiss caption error" size="sm" onClick={stop} />
          </Row>
        </Row>
      ) : active && !paused ? (
        <Speech line={line} />
      ) : (
        <Row gap="xs" align="start" justify="center" text="sm" ink="muted">
          <FirstLine>
            <Captions size={16} aria-hidden />
          </FirstLine>
          <span className="min-w-0 wrap-anywhere">
            {paused ? 'Captions paused while deafened' : 'Starting captions…'}
          </span>
        </Row>
      )}
    </Surface>
  )
}
