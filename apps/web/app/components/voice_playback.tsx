'use client'
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react'
import { Volume2 } from 'lucide-react'
import type { CallPlace } from '../lib/client/calls'
import { audibleStreams, streamOwner } from '../lib/guest_voice'
import { decodeLevel, playbackKey, readLevel, useVoiceLevel } from '../lib/voice_volume'
import type { VoiceDevices } from '../lib/voice_devices'
import { playVoice, VoiceOutput } from '../lib/voice_output'
import type { LiveAudio } from '../lib/transcription/live'
import { Button } from './controls'

const noTrack = () => null
export const CaptionInput = createContext<LiveAudio | null>(null)

function RemoteAudio({
  who,
  stream,
  muted,
  setting,
  output,
  devices,
  setError,
  onAutoplay,
}: {
  who: string
  stream: MediaStream
  muted: boolean
  setting: string | null
  output: VoiceOutput
  devices: VoiceDevices
  setError?: (message: string) => void
  onAutoplay: (player: HTMLAudioElement, blocked: boolean) => void
}) {
  const ref = useRef<HTMLAudioElement>(null)
  const [player, replacePlayer] = useState(0)
  const route = useRef<{
    track: MediaStreamTrack
    stream: MediaStream
    adjusted: ReturnType<VoiceOutput['adjust']> | null
  } | null>(null)
  const level = useVoiceLevel(setting)
  const adjusted = level.volume !== 100 && level.volume > 0
  const subscribe = useCallback(
    (changed: () => void) => {
      stream.addEventListener('addtrack', changed)
      stream.addEventListener('removetrack', changed)
      return () => {
        stream.removeEventListener('addtrack', changed)
        stream.removeEventListener('removetrack', changed)
      }
    },
    [stream]
  )
  const track = useSyncExternalStore(subscribe, () => stream.getAudioTracks()[0] ?? null, noTrack)
  const quiet = muted || level.muted || level.volume === 0
  const captions = useContext(CaptionInput)
  useLayoutEffect(() => {
    const el = ref.current
    if (!captions || !el || !track || quiet || who.endsWith(':screen')) return
    const routed = () =>
      route.current?.track === track &&
      el.srcObject === route.current.stream &&
      (!route.current.adjusted || !output.suspended)
    return captions.listen({ who, track, stream, player: el, setting, routed })
  }, [captions, player, who, track, stream, quiet, setting, adjusted, output])
  useEffect(() => {
    const el = ref.current
    if (quiet || !el || !track || track.readyState === 'ended') return
    const initial = decodeLevel(readLevel(setting)).volume
    let applied: ReturnType<VoiceOutput['adjust']> | null = null
    if (adjusted && typeof AudioContext === 'function') {
      try {
        applied = output.adjust(track, initial)
      } catch {
        setError?.('Couldn’t adjust call audio. Using system volume.')
      }
    }
    route.current = {
      track,
      stream: applied?.stream ?? new MediaStream([track]),
      adjusted: applied,
    }
    el.volume = applied ? 1 : Math.min(initial / 100, 1)
    const clear = () => onAutoplay(el, false)
    const disconnect = playVoice(devices, el, route.current.stream, {
      resume: async () => {
        if (!applied) return
        if (output.suspended && !el.muted) onAutoplay(el, true)
        await output.resume()
      },
      playing: clear,
      detached: clear,
      replace: () => replacePlayer(n => n + 1),
      failed: error => {
        if (error instanceof DOMException && error.name === 'NotAllowedError') onAutoplay(el, true)
      },
    })
    let closed = false
    const ended = () => {
      if (closed) return
      closed = true
      disconnect()
      applied?.close()
      route.current = null
    }
    track.addEventListener('ended', ended, { once: true })
    return () => {
      track.removeEventListener('ended', ended)
      ended()
    }
  }, [track, quiet, adjusted, setting, output, devices, onAutoplay, setError, player])
  useEffect(() => {
    if (route.current?.adjusted) route.current.adjusted.level(level.volume)
    else if (ref.current) ref.current.volume = Math.min(level.volume / 100, 1)
  }, [level.volume])
  return <audio key={player} ref={ref} data-remote-audio autoPlay muted={quiet} />
}

export function CallPlayback({
  place,
  streams,
  silenced,
  deafened,
}: {
  place: CallPlace
  streams: [string, MediaStream][]
  silenced: string[]
  deafened: boolean
}) {
  return (
    <VoicePlayers
      place={place}
      devices={place.account.voiceDevices}
      audible={audibleStreams(streams, silenced, deafened)}
    />
  )
}

export function VoicePlayers({
  place = null,
  devices,
  audible,
}: {
  place?: CallPlace | null
  devices: VoiceDevices
  audible: ReturnType<typeof audibleStreams>
}) {
  const [output] = useState(() => new VoiceOutput())
  const [blocked, setBlocked] = useState(false)
  const captions = useContext(CaptionInput)
  useLayoutEffect(() => {
    if (!blocked) captions?.refresh()
  }, [blocked, captions])
  const players = useRef<HTMLDivElement>(null)
  const waiting = useRef(new Set<HTMLAudioElement>())
  const onAutoplay = useCallback((player: HTMLAudioElement, waitingForGesture: boolean) => {
    if (waitingForGesture) waiting.current.add(player)
    else waiting.current.delete(player)
    setBlocked(waiting.current.size > 0)
  }, [])
  const resume = useCallback(() => {
    const resumed = output.resume().catch(() => {})
    for (const el of waiting.current) {
      const source = el.srcObject
      if (!source) continue
      void Promise.all([resumed, el.play()]).then(
        () => {
          if (el.srcObject === source) onAutoplay(el, false)
        },
        (e: unknown) => {
          if (
            el.srcObject === source &&
            players.current?.contains(el) &&
            e instanceof DOMException &&
            e.name === 'NotAllowedError'
          )
            onAutoplay(el, true)
        }
      )
    }
  }, [output, onAutoplay])
  useEffect(() => () => output.close(), [output])
  useEffect(() => {
    if (!blocked) return
    window.addEventListener('pointerdown', resume)
    window.addEventListener('keydown', resume)
    return () => {
      window.removeEventListener('pointerdown', resume)
      window.removeEventListener('keydown', resume)
    }
  }, [blocked, resume])
  return (
    <>
      <div ref={players} hidden>
        {audible.map(({ key, stream, muted }) => (
          <RemoteAudio
            key={key}
            who={key}
            stream={stream}
            muted={muted}
            output={output}
            devices={devices}
            setError={place?.account.store.getState().setError}
            onAutoplay={onAutoplay}
            setting={playbackKey(
              place,
              streamOwner(key),
              key.endsWith(':screen') ? 'screen' : 'voice'
            )}
          />
        ))}
      </div>
      {blocked && (
        <div className="fixed top-below-bar left-1/2 z-top -translate-x-1/2">
          <Button onClick={resume} variant="inverse" size="md" raised icon={Volume2}>
            Click to enable audio
          </Button>
        </div>
      )}
    </>
  )
}
