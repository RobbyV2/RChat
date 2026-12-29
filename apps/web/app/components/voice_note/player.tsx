'use client'

import { Captions, Pause, Play, X } from 'lucide-react'
import {
  lazy,
  Suspense,
  useCallback,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from 'react'
import { combineSignals } from '../../lib/abort'
import { fmtSize } from '../../lib/bytes'
import { client } from '../../lib/client/client'
import { useAccount, useStore } from '../../lib/client/react'
import { onDeadline } from '../../lib/deadline_list'
import { cardMenu, pct, type FileExtra } from '../../lib/file_card'
import { notAName } from '../../lib/names'
import { isVoiceNote, PREVIEW_MAX } from '../../lib/sniff'
import { useMask } from '../../lib/store'
import { decodeMessage, wav } from '../../lib/transcription/audio'
import { modelDownloads } from '../../lib/transcription/download'
import { transcriptionOptions } from '../../lib/transcription/preferences'
import { viewKey } from '../../lib/view'
import {
  audioBlob,
  duration,
  elapsedLabel,
  holdMedia,
  seekAudio,
  shortClip,
  speeds,
} from '../../lib/voice_note/playback'
import { longPress } from '../context_menu'
import { Button, IconButton } from '../controls'
import { FileCard, FileDownload, useFileMenu, type FileCardProps } from '../file_card'
import { Grid, Row, Surface } from '../layout'
import { Waveform } from './waveform'

const TranscriptAction = lazy(() =>
  import('../transcription').then(m => ({ default: m.TranscriptAction }))
)

type PlayerProps = {
  card?: FileCardProps
  // Saved conversations must never open a model download or contact a provider.
  offline?: boolean
  durationMs?: number
  expires?: number | null
  label?: string
  track?: ReactNode
  onError?: () => void
} &
  // Either a checked local object URL held by a P2P tile or revealed post,
  // or a protected download initiated by the reader.
  ({ src: string; load?: never } | { src?: never; load(signal: AbortSignal): Promise<Blob | null> })

// Letters, remote messages and sealed files retain their own authenticated
// download action. There is no shareable address for these attachments.
export function AudioAttachment({
  name,
  size,
  own = false,
  save,
  busy,
  load,
  expires,
  footer,
  data,
  offline,
}: {
  name: string
  size: number | null
  own?: boolean
  save(): void
  busy: boolean
  load(signal: AbortSignal): Promise<Blob | null>
  expires?: number | null
  footer?: ReactNode
  data?: FileCardProps['data']
  offline?: boolean
}) {
  return (
    <VoicePlayer
      expires={expires}
      offline={offline}
      load={load}
      card={{
        name,
        own,
        fileMask: true,
        kind: 'audio',
        size,
        progress: null,
        primary: { label: offline ? 'Save' : 'Download', disabled: busy, onClick: save },
        menu: { download: busy ? null : save, link: null },
        footer,
        data,
      }}
    />
  )
}

export function VoicePlayer(props: PlayerProps) {
  const account = useAccount()
  const version = useSyncExternalStore(client.subscribe, client.shownVersion, client.shownVersion)
  const place = useStore(s => s.view && viewKey(s.view))
  const session = account.lifetime.sessionMark()
  const [closed, close] = useState(false)
  const expires = props.expires ?? null
  useLayoutEffect(() => {
    const end = () => close(true)
    session.addEventListener('abort', end)
    const cancel = onDeadline(account.time, expires, end)
    return () => {
      session.removeEventListener('abort', end)
      cancel()
    }
  }, [account, expires, session])
  if (closed || session.aborted || (expires !== null && account.time.now() >= expires * 1000))
    return null
  if (props.src !== undefined && !props.src.startsWith('blob:'))
    return props.card ? <FileCard {...props.card} /> : null
  const key = JSON.stringify([version, account.renderKey, place, props.card?.name, props.src])
  return <Player key={key} {...props} />
}

function Player({ card, src, load, durationMs, label, track, onError, offline }: PlayerProps) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const shown = useMask(card?.own, card?.fileMask)(card?.name ?? '')
  const note = !card || isVoiceNote(card.name)
  const audio = useRef<HTMLAudioElement>(null)
  const request = useRef<AbortController | null>(null)
  const [busy, setBusy] = useState(false)
  const [local, setLocal] = useState<{ url: string; blob: Blob } | null>(null)
  const [open, setOpen] = useState(false)
  const [error, setError] = useState('')
  const [failed, setFailed] = useState(false)
  const [speed, setSpeed] = useState(0)
  const [length, setLength] = useState(duration((durationMs ?? 0) / 1000))
  const [position, setPosition] = useState(0)
  const [playing, setPlaying] = useState(false)
  const [played, setPlayed] = useState(false)
  const [fallback, setFallback] = useState<string>()
  const url = fallback ?? src ?? local?.url
  const source = local?.blob ?? src
  const start = useRef(false)
  const afterLoad = useRef<{ seconds: number; resume: boolean } | null>(null)
  const stopSeek = useRef<() => void>(() => {})
  const owned = useRef<string[]>([])
  const makeUrl = (blob: Blob) => {
    const url = URL.createObjectURL(blob)
    owned.current.push(url)
    return url
  }

  const attach = useCallback((element: HTMLAudioElement | null) => holdMedia(element, audio), [])
  const release = useCallback(() => {
    request.current?.abort()
    stopSeek.current()
    for (const url of owned.current.splice(0)) URL.revokeObjectURL(url)
  }, [])
  useLayoutEffect(() => release, [release])

  const fail = () => {
    release()
    setLocal(null)
    setFallback(undefined)
    setFailed(true)
    setOpen(false)
    onError?.()
  }
  const seek = (seconds: number, replay = false) => {
    const element = audio.current
    if (!element || request.current || session.aborted) return
    stopSeek.current()
    setPosition(seconds)
    if (fallback || !source || !shortClip(length)) {
      element.currentTime = seconds
      return
    }
    stopSeek.current = seekAudio(element, account.time, seconds, async () => {
      if (audio.current !== element || session.aborted || request.current) return
      const resume = replay || !element.paused
      element.pause()
      const controller = new AbortController()
      const { signal, dispose } = combineSignals(session, controller.signal)
      request.current = controller
      setBusy(true)
      try {
        // Seek only the local PCM copy. Save and transcript actions keep
        // the original. A malformed duration cannot create an unbounded WAV.
        const samples = await decodeMessage(source, signal, PREVIEW_MAX)
        signal.throwIfAborted()
        if (!shortClip(samples.length / 16000)) throw new Error()
        afterLoad.current = { seconds, resume }
        setFallback(makeUrl(wav(samples)))
      } catch {
        if (!signal.aborted) {
          setPosition(duration(element.currentTime))
          setError('This browser couldn’t seek in this recording.')
        }
      } finally {
        dispose()
        if (request.current === controller) {
          request.current = null
          setBusy(false)
        }
      }
    })
  }
  const play = () => {
    const element = audio.current
    if (!element || session.aborted) return
    setError('')
    if (!element.paused) {
      element.pause()
      return
    }
    if (note && element.ended) seek(0, true)
    element.playbackRate = speeds[speed]
    void element.play().catch(reason => {
      if (audio.current !== element || reason?.name === 'AbortError') return
      if (reason?.name === 'NotAllowedError') setError('Ready to play. Press Play again.')
      else fail()
    })
  }

  // An authorized response mounts the media element. Never start it for
  // someone who only asked to read the transcript.
  useLayoutEffect(() => {
    if (url && start.current) {
      start.current = false
      play()
    }
  }, [url])

  const cancel = () => {
    request.current?.abort()
    request.current = null
    setBusy(false)
  }
  const read = async (intent: 'play' | 'transcript') => {
    if (session.aborted || request.current || (offline && intent === 'transcript')) return
    if (intent === 'transcript' && modelDownloads.reveal(transcriptionOptions(account).state.get()))
      return
    if (url) {
      if (intent === 'play') play()
      else setOpen(true)
      return
    }
    if (!load) return
    const controller = new AbortController()
    const { signal, dispose } = combineSignals(session, controller.signal)
    request.current = controller
    setError('')
    setBusy(true)
    try {
      const blob = await audioBlob(await load(signal))
      if (signal.aborted) return
      if (!blob) return fail()
      start.current = intent === 'play'
      setLocal({ url: makeUrl(blob), blob })
      setOpen(intent === 'transcript')
    } catch {
      if (!signal.aborted) setError('Couldn’t load the audio. Try again.')
    } finally {
      dispose()
      if (request.current === controller) {
        request.current = null
        setBusy(false)
      }
    }
  }
  const transcript: FileExtra = { kind: 'transcript', run: () => void read('transcript') }
  const menu = useFileMenu({
    ...cardMenu(
      shown,
      card ?? {
        primary: { label: 'Download' },
        progress: null,
        menu: { download: null, link: null },
      }
    ),
    extra: offline || busy || failed ? [] : [transcript],
  })
  const dialog = open && source && (
    <Suspense fallback={<span role="status">Opening transcript…</span>}>
      <TranscriptAction
        source={source}
        name={shown || undefined}
        open
        onClose={() => setOpen(false)}
      />
    </Suspense>
  )
  const notice = error && (
    <p role="status" className="text-xs text-error">
      {error}
    </p>
  )

  if (failed)
    return card ? (
      <FileCard {...card}>
        <p role="status" className="text-xs text-error">
          This audio couldn’t be played.
        </p>
        {card.children}
      </FileCard>
    ) : null

  // Music and other audio files retain the browser's controls, including
  // volume. Their card and its menu both gain the transcript action.
  if (card && !note) {
    const extra: FileExtra[] = []
    if (!url) extra.push({ kind: 'audio', run: () => void read('play') })
    if (!offline) extra.push(transcript)
    return (
      <FileCard {...card} extra={busy ? [] : extra}>
        {url && (
          <audio ref={attach} src={url} controls className="msg-part-loose w-full" onError={fail} />
        )}
        {busy && (
          <Row gap="xs">
            <span role="status" className="text-sm">
              Loading audio…
            </span>
            <Button onClick={cancel}>Cancel</Button>
          </Row>
        )}
        {notice}
        {card.children}
        {dialog}
      </FileCard>
    )
  }

  const update = (element: HTMLAudioElement) => {
    if (duration(element.duration)) setLength(element.duration)
    setPosition(duration(element.currentTime))
  }
  const changeSpeed = () => {
    const next = (speed + 1) % speeds.length
    if (audio.current) audio.current.playbackRate = speeds[next]
    setSpeed(next)
  }
  const speedLabel = notAName(`Playback speed, ${speeds[speed]}×`)
  return (
    <div
      {...(menu ? longPress(menu) : {})}
      {...card?.data}
      data-voice-note=""
      role="group"
      aria-label={label || 'Voice message'}
      className={
        card
          ? '@container msg-part w-80 min-w-0 max-w-full'
          : '@container w-full min-w-0 max-w-full'
      }
    >
      <Surface
        pad="sm"
        tone="base"
        look={
          card?.dashed ? 'border border-dashed border-tertiary/60' : 'border border-outline-variant'
        }
      >
        {url && (
          <audio
            ref={attach}
            src={url}
            preload={card || fallback ? 'metadata' : 'none'}
            onLoadedMetadata={e => {
              const pending = afterLoad.current
              if (pending && fallback) {
                afterLoad.current = null
                e.currentTarget.currentTime = Math.min(
                  pending.seconds,
                  duration(e.currentTarget.duration) || pending.seconds
                )
                if (pending.resume) play()
              }
              update(e.currentTarget)
            }}
            onDurationChange={e => update(e.currentTarget)}
            onTimeUpdate={e => update(e.currentTarget)}
            onPlaying={() => {
              setPlaying(true)
              setPlayed(true)
            }}
            onPause={() => setPlaying(false)}
            onEnded={() => setPlaying(false)}
            onError={fail}
          >
            {track}
          </audio>
        )}
        {/* The label starts under the waveform. Give the other tools their own row
            until four touch buttons and the seek target can fit side by side. */}
        <Grid cols="pair" gap="sm" lineGap="none" align="center">
          <IconButton
            icon={busy ? X : playing ? Pause : Play}
            label={
              busy ? 'Cancel loading audio' : playing ? 'Pause voice message' : 'Play voice message'
            }
            size="lg"
            tone="filled"
            onClick={busy ? cancel : () => void read('play')}
          />
          <Waveform
            source={played ? source : undefined}
            length={url ? length : 0}
            position={position}
            seek={seek}
          />
          <span
            dir="ltr"
            className="col-start-2 text-xs wrap-anywhere text-on-surface-variant tabular-nums @3xs:@min-[272px]:col-end-4"
          >
            {busy
              ? 'Loading audio…'
              : length
                ? elapsedLabel(position, length)
                : card?.size
                  ? `Voice message · ${fmtSize(card.size)}`
                  : 'Voice message'}
          </span>
          <Row
            gap="2xs"
            justify="end"
            wrap
            place="col-span-2"
            look="@3xs:@min-[272px]:col-start-3 @3xs:@min-[272px]:col-end-4 @3xs:@min-[272px]:row-start-1"
          >
            <Button variant="inherit" label={speedLabel} title={speedLabel} onClick={changeSpeed}>
              <span className="min-w-8 text-xs font-semibold whitespace-nowrap text-on-surface-variant tabular-nums">
                {speeds[speed]}×
              </span>
            </Button>
            {!offline && (
              <IconButton
                icon={Captions}
                size="lg"
                label="View transcript"
                aria-haspopup="dialog"
                onClick={transcript.run}
                disabled={busy}
              />
            )}
            {card &&
              (card.progress && card.onCancel ? (
                <IconButton icon={X} size="lg" label="Cancel download" onClick={card.onCancel} />
              ) : (
                <FileDownload primary={card.primary} shown={shown} compact />
              ))}
          </Row>
        </Grid>
        {card?.progress && (
          <span role="status" className="text-xs text-on-surface-variant tabular-nums">
            {card.leaving ?? 'Downloading'} {pct(card.progress)}%
          </span>
        )}
        {notice}
        {card?.children}
      </Surface>
      {card?.footer}
      {dialog}
    </div>
  )
}
