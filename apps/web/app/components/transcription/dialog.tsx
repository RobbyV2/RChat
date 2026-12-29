'use client'

import { Copy } from 'lucide-react'
import { useEffectEvent, useId, useLayoutEffect, useRef, useState } from 'react'
import { client } from '../../lib/client/client'
import { sharing } from '../../lib/platform'
import { useMask } from '../../lib/store'
import {
  approvedTranscriber,
  decodeMessage,
  downloadModel,
  hasLocalModel,
  type Plan,
} from '../../lib/transcription'
import { viewKey } from '../../lib/view'
import { modelDownloads } from '../../lib/transcription/download'
import { Button } from '../controls'
import { Covered } from '../covered'
import { Row, Stack } from '../layout'
import { FieldError, MaskedText, Note, TopDialog } from '../ui'
import { DownloadNote, languageName, modelName, Progress, useOptions } from './model'
import { useEphemeralText } from './text'

type Props = { onClose(): void } & (
  | { source: Blob | string; name?: string; onReady?: never }
  | { source?: never; name?: never; onReady(): void }
)
type Step =
  | { kind: 'ask'; download: boolean }
  | { kind: 'downloading' }
  | { kind: 'busy'; label: string; fraction?: number }
  | { kind: 'error'; message: string }
  | { kind: 'done'; text: string }

function Consent({ plan, live, download }: { plan: Plan; live: boolean; download: boolean }) {
  const { prefs } = plan
  if (prefs.provider === 'remote')
    return (
      <>
        <p>
          {live
            ? 'Send the voices you hear in this call or stage to this service until you stop captions or leave?'
            : 'Send the audio from this message to this service?'}
        </p>
        <Covered what="address" as="p" dir="ltr" look="font-medium wrap-anywhere">
          {prefs.endpoint}
        </Covered>
        <p className="text-sm wrap-anywhere">
          Model · <bdi>{prefs.endpointModel}</bdi>
        </p>
        <p>
          The service can hear the audio even if the conversation is encrypted. It may keep
          recordings or charge for use. Only send audio you have permission to share.
        </p>
      </>
    )
  return (
    <>
      <p className="font-medium">{modelName(prefs.model, download)}</p>
      {download && <DownloadNote />}
      <p>
        {live
          ? 'Whisper captions the voices you hear in this call or stage.'
          : 'Whisper transcribes this recording.'}{' '}
        Audio stays on this device.
      </p>
      <Note>
        Language · {languageName(prefs.language || 'en')}. Change the model or language in
        Accessibility.
      </Note>
    </>
  )
}

export function TranscriptDialog({ source, name, onReady, onClose }: Props) {
  const title = useId()
  const description = useId()
  const { account, options, plan } = useOptions()
  const { prefs } = plan
  const local = prefs.provider === 'local'
  const [request] = useState({ source, name, plan })
  const [step, setStep] = useState<Step>(
    local
      ? { kind: 'busy', label: 'Checking for a downloaded model…' }
      : { kind: 'ask', download: false }
  )
  const [copied, setCopied] = useState('')
  const current = useRef<AbortController | null>(null)
  const cancel = useRef<HTMLButtonElement>(null)
  const close = () => {
    current.current?.abort()
    onClose()
  }

  const run = async (signal: AbortSignal, download: boolean) => {
    const working = (label: string, fraction?: number) => {
      if (!signal.aborted) setStep({ kind: 'busy', label, fraction })
    }
    try {
      signal.throwIfAborted()
      if (download) {
        const here = account.store.navigationMark()
        const shown = client.shownVersion()
        setStep({ kind: 'downloading' })
        const ready = await downloadModel(plan)
        signal.throwIfAborted()
        // A second navigation can start before a changed view reaches the store.
        if (
          !ready ||
          plan.signal.aborted ||
          here !== account.store.navigationMark() ||
          shown !== client.shownVersion()
        )
          return close()
      }
      if (local) options.approvedModel = prefs.model
      if (onReady) return onReady()
      working('Reading audio…')
      const samples = await decodeMessage(source, signal)
      signal.throwIfAborted()
      const label = local ? 'Transcribing on this device…' : 'Sending audio for transcription…'
      working(label)
      const transcribe = approvedTranscriber(plan, signal)
      const text = await transcribe(samples, signal, n => working(label, n))
      if (!signal.aborted) setStep({ kind: 'done', text })
    } catch (e) {
      if (!signal.aborted)
        setStep({
          kind: 'error',
          message: e instanceof Error ? e.message : 'Couldn’t transcribe this audio.',
        })
    }
  }

  const check = async (signal: AbortSignal) => {
    if (!local) {
      setStep({ kind: 'ask', download: false })
      return
    }
    if (modelDownloads.reveal(plan)) return close()
    setStep({ kind: 'busy', label: 'Checking for a downloaded model…' })
    const installed = await hasLocalModel(prefs.model).catch(() => false)
    if (signal.aborted) return
    if (modelDownloads.reveal(plan)) return close()
    if (installed && (options.approvedModel === prefs.model || prefs.automatic)) {
      void run(signal, false)
    } else setStep({ kind: 'ask', download: !installed })
  }

  // Pin the media, account and plan while this view is open, including while
  // the browser is decoding. Neither a retry nor a late result can use a new one.
  const dismiss = useEffectEvent(close)
  const begin = useEffectEvent(check)
  useLayoutEffect(() => {
    if (
      plan !== request.plan ||
      source !== request.source ||
      name !== request.name ||
      plan.signal.aborted
    ) {
      dismiss()
      return
    }
    const job = new AbortController()
    current.current = job
    const { signal } = job
    const shown = client.shownVersion()
    const here = account.store.navigationMark()
    const place = () => {
      const { view } = account.store.getState()
      return view && viewKey(view)
    }
    const original = place()
    const leave = () => dismiss()
    const moved = () => {
      if (
        shown !== client.shownVersion() ||
        account.store.navigationMark() !== here ||
        place() !== original
      )
        leave()
    }
    const off = client.subscribe(moved)
    const unwatch = account.store.subscribe(moved)
    signal.addEventListener(
      'abort',
      () => {
        off()
        unwatch()
      },
      { once: true }
    )
    plan.signal.addEventListener('abort', leave, { signal })
    window.addEventListener('pagehide', leave, { signal })
    void begin(signal)
    return () => job.abort()
  }, [account, request, plan, source, name])

  const file = useMask(false, true)(name ?? '')
  const text = step.kind === 'done' ? step.text : ''
  const shown = useEphemeralText(text)
  const copy = async () => {
    const job = current.current
    if (!job || job.signal.aborted) return
    const ok = await sharing(account)
      .copyText(shown)
      .catch(() => false)
    if (!job.signal.aborted)
      setCopied(ok ? 'Transcript copied.' : 'Couldn’t copy. Select the text to copy it manually.')
  }
  const needsEndpoint = !local && !prefs.endpoint
  const live = !!onReady

  // Keep only the original view's cancellation checks mounted while the
  // notification owns progress. Leaving this view drops the continuation.
  if (step.kind === 'downloading') return null

  return (
    <TopDialog
      labelledBy={title}
      describedBy={step.kind === 'ask' ? description : undefined}
      wide
      backdrop
      initialFocus={cancel}
      onCancel={close}
      actions={
        <Row gap="sm" justify="end" wrap onClick={e => e.stopPropagation()}>
          <Button ref={cancel} onClick={close}>
            {step.kind === 'done' || step.kind === 'error' || needsEndpoint ? 'Close' : 'Cancel'}
          </Button>
          {step.kind === 'ask' && !needsEndpoint && (
            <Button
              variant="filled"
              onClick={() => {
                if (current.current) void run(current.current.signal, step.download)
              }}
            >
              {!local
                ? live
                  ? 'Send audio for this call'
                  : 'Send this audio'
                : step.download
                  ? live
                    ? 'Download and start captions'
                    : 'Download and transcribe'
                  : live
                    ? 'Start captions'
                    : 'Transcribe on this device'}
            </Button>
          )}
          {step.kind === 'error' && (
            <Button
              variant="tonal"
              onClick={() => {
                if (current.current) void check(current.current.signal)
              }}
            >
              Retry
            </Button>
          )}
          {text && (
            <Button variant="tonal" icon={Copy} onClick={copy}>
              Copy transcript
            </Button>
          )}
        </Row>
      }
    >
      <Stack gap="md" text="sm" onClick={e => e.stopPropagation()}>
        <h2 id={title} className="text-lg font-medium">
          {live ? 'Live captions' : 'Audio transcript'}
        </h2>
        {file && (
          <Covered
            what="preview"
            as="p"
            dir="auto"
            look="line-clamp-2 wrap-anywhere text-on-surface-variant"
          >
            {file}
          </Covered>
        )}
        {step.kind === 'ask' && (
          <Stack gap="sm" id={description} role="status">
            {needsEndpoint ? (
              <p>Set the transcription endpoint and model in Accessibility first.</p>
            ) : (
              <Consent plan={plan} live={live} download={step.download} />
            )}
          </Stack>
        )}
        {step.kind === 'busy' && <Progress label={step.label} fraction={step.fraction} />}
        {step.kind === 'error' && <FieldError message={step.message} />}
        {step.kind === 'done' && (
          <>
            <p role="status">
              {copied || (text ? 'Transcript ready.' : 'No speech was detected.')}
            </p>
            {text && (
              <Covered
                what="preview"
                as="div"
                role="region"
                aria-label="Transcript"
                tabIndex={0}
                dir="auto"
                look="select-text text-base leading-relaxed whitespace-pre-wrap wrap-anywhere"
              >
                <p>
                  <MaskedText text={text} shown={shown} />
                </p>
              </Covered>
            )}
            <Note>
              {local ? modelName(prefs.model) : 'Transcription API'} · Text may contain mistakes.
              RChat discards it when you close this view.
            </Note>
          </>
        )}
      </Stack>
    </TopDialog>
  )
}
