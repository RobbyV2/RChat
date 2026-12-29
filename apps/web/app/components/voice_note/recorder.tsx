'use client'

import { Check, Mic, Square } from 'lucide-react'
import { useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { fmtSize } from '../../lib/bytes'
import { useAccount, useClock } from '../../lib/client/react'
import { fmtDuration } from '../../lib/voice_layout'
import {
  RECORD_SECONDS,
  recordingLimit,
  recordVoice,
  type RecordingStep,
} from '../../lib/voice_note/record'
import { recordingScope } from '../../lib/voice_note/record_scope'
import { Button, IconButton } from '../controls'
import { Row, Stack } from '../layout'
import { FieldError, TopDialog } from '../ui'

interface Props {
  onRecorded(file: File): void | Promise<void>
  disabled?: boolean
  maxBytes?: number
  trigger?(start: () => void, disabled: boolean): ReactNode
}

type Step =
  | RecordingStep
  | { kind: 'asking' }
  | { kind: 'error'; message: string }
  | { kind: 'preview'; file: File; busy?: boolean; error?: string }

function RecordingTime({ started }: { started: number }) {
  const time = useClock()
  const [seconds, setSeconds] = useState(0)
  useLayoutEffect(
    () => time.every(1000, () => setSeconds(Math.floor((time.elapsed() - started) / 1000))),
    [started, time]
  )
  return (
    <Row gap="sm" lineGap="2xs" wrap>
      <Row as="span" gap="xs" role="status">
        <Mic size={18} aria-hidden className="shrink-0 text-error" />
        Recording
      </Row>
      <span role="timer" dir="ltr" className="ml-auto tabular-nums">
        {fmtDuration(seconds)} / {fmtDuration(RECORD_SECONDS)}
      </span>
    </Row>
  )
}

function Preview({ file, failed }: { file: File; failed(): void }) {
  const player = useRef<HTMLAudioElement>(null)
  useLayoutEffect(() => {
    const audio = player.current!
    const url = URL.createObjectURL(file)
    audio.src = url
    return () => {
      audio.pause()
      audio.removeAttribute('src')
      audio.load()
      URL.revokeObjectURL(url)
    }
  }, [file])
  return (
    <>
      <Row as="p" gap="sm" lineGap="2xs" wrap role="status">
        Preview recording
        <span className="ml-auto text-on-surface-variant tabular-nums">{fmtSize(file.size)}</span>
      </Row>
      <audio
        aria-label="Voice message preview"
        ref={player}
        controls
        preload="metadata"
        className="block w-full min-w-0"
        onError={failed}
      />
    </>
  )
}

// Keep this mounted when closing a trigger menu. Key by draft so changing
// threads, peer destinations or letters also drops an unconfirmed take.
export function VoiceRecorder({ disabled, maxBytes, trigger, onRecorded }: Props) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const limit = recordingLimit(maxBytes)
  const blocked = !!disabled || !limit || session.aborted
  const [step, setStep] = useState<Step | null>(null)
  const current = useRef<ReturnType<typeof recordingScope> | null>(null)
  const title = useId()
  const cancel = () => current.current?.abort()
  useLayoutEffect(() => {
    setStep(null)
    return () => {
      const take = current.current
      current.current = null
      take?.abort()
    }
  }, [account, session, limit, blocked])

  const start = () => {
    if (blocked || session.aborted || document.hidden) return
    cancel()
    const take = recordingScope(account)
    current.current = take
    const { signal } = take
    signal.addEventListener(
      'abort',
      () => {
        if (current.current !== take) return
        current.current = null
        setStep(null)
      },
      { once: true }
    )
    window.addEventListener('pagehide', take.abort, { signal })
    document.addEventListener(
      'visibilitychange',
      () => {
        if (document.hidden) take.abort()
      },
      { signal }
    )
    setStep({ kind: 'asking' })
    void recordVoice({
      signal,
      time: account.time,
      device: account.voiceDevices.current('audioinput'),
      maxBytes: limit,
      update: next => !signal.aborted && setStep(next),
    }).then(
      file => (take.valid() ? setStep({ kind: 'preview', file }) : take.abort()),
      error => {
        if (!signal.aborted)
          setStep({
            kind: 'error',
            message: error instanceof Error ? error.message : 'Couldn’t record audio.',
          })
      }
    )
  }
  const attach = async () => {
    const take = current.current
    if (!take || blocked || step?.kind !== 'preview' || step.busy) return
    if (!take.valid()) return take.abort()
    setStep({ ...step, busy: true })
    try {
      await onRecorded(step.file)
      take.abort()
    } catch {
      if (!take.signal.aborted)
        setStep({ ...step, error: 'Couldn’t attach this recording. Try again.' })
    }
  }
  const busy = step?.kind === 'preview' && !!step.busy
  return (
    <>
      {trigger ? (
        trigger(start, blocked)
      ) : (
        <IconButton
          data-record-voice
          icon={Mic}
          label="Record voice message"
          aria-haspopup="dialog"
          disabled={blocked}
          onClick={start}
        />
      )}
      {step && !blocked && (
        <TopDialog
          labelledBy={title}
          backdrop
          onCancel={() => !busy && cancel()}
          actions={
            <Row gap="xs" lineGap="2xs" justify="end" wrap>
              <Button disabled={busy} onClick={cancel}>
                Cancel
              </Button>
              {step.kind === 'recording' && (
                <Button icon={Square} variant="filled-danger" onClick={step.stop}>
                  Stop recording
                </Button>
              )}
              {(step.kind === 'error' || step.kind === 'preview') && (
                <Button disabled={busy} onClick={start}>
                  Record again
                </Button>
              )}
              {step.kind === 'preview' && (
                <Button icon={Check} variant="filled" busy={busy} onClick={attach}>
                  Attach recording
                </Button>
              )}
            </Row>
          }
        >
          <Stack gap="sm" text="sm">
            <h2 id={title} className="text-lg font-medium">
              Voice message
            </h2>
            {step.kind === 'asking' && <p role="status">Waiting for microphone access…</p>}
            {step.kind === 'recording' && (
              <>
                <RecordingTime started={step.started} />
                <p className="text-xs text-on-surface-variant">
                  Stop to preview before attaching. Limit {fmtSize(limit)}.
                </p>
              </>
            )}
            {step.kind === 'finishing' && <p role="status">Preparing preview…</p>}
            {step.kind === 'error' && <FieldError message={step.message} />}
            {step.kind === 'preview' && (
              <>
                <Preview
                  file={step.file}
                  failed={() =>
                    setStep({
                      kind: 'error',
                      message: 'Couldn’t play this recording. Try recording again.',
                    })
                  }
                />
                <FieldError message={step.error ?? null} />
              </>
            )}
          </Stack>
        </TopDialog>
      )}
    </>
  )
}
