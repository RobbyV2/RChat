'use client'
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { Volume2 } from 'lucide-react'
import { useStore } from '../lib/client/react'
import type { CallPlace } from '../lib/client/calls'
import { audibleStreams, streamOwner } from '../lib/guest_voice'
import { decodeLevel, playbackKey, readLevel, useVoiceLevel } from '../lib/voice_volume'
import type { VoiceDevices } from '../lib/voice_devices'
import { VoiceOutput } from '../lib/voice_output'
import { Button } from './controls'

const noTrack = () => null

function RemoteAudio({
  stream,
  muted,
  setting,
  output,
  devices,
  onAutoplay,
}: {
  stream: MediaStream
  muted: boolean
  setting: string | null
  output: VoiceOutput
  devices: VoiceDevices
  onAutoplay: (player: HTMLAudioElement, blocked: boolean) => void
}) {
  const ref = useRef<HTMLAudioElement>(null)
  const route = useRef<ReturnType<VoiceOutput['adjust']> | null>(null)
  const setError = useStore(s => s.setError)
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
  useEffect(() => {
    const el = ref.current
    if (!el) return
    const initial = decodeLevel(readLevel(setting)).volume
    let applied: ReturnType<VoiceOutput['adjust']> | null = null
    if (track && track.readyState !== 'ended' && adjusted && typeof AudioContext === 'function') {
      try {
        applied = output.adjust(track, initial)
      } catch (cause) {
        const reason = cause instanceof Error ? cause.message : String(cause)
        setError(`Couldn't adjust call audio. Using the browser's volume control. ${reason}`)
      }
    }
    route.current = applied
    el.volume = applied ? 1 : Math.min(initial / 100, 1)
    let attempt = 0
    const disconnect = devices.connect(el, ready => {
      const mine = ++attempt
      if (!ready) {
        onAutoplay(el, false)
        el.pause()
        el.srcObject = null
        return
      }
      el.srcObject = applied?.stream ?? stream
      if (output.suspended && track && !el.muted) onAutoplay(el, true)
      void Promise.all([output.resume(), el.play()]).then(
        () => {
          if (attempt === mine) onAutoplay(el, false)
        },
        (e: unknown) => {
          if (attempt === mine && e instanceof DOMException && e.name === 'NotAllowedError')
            onAutoplay(el, true)
        }
      )
    })
    return () => {
      ++attempt
      disconnect()
      onAutoplay(el, false)
      el.pause()
      el.srcObject = null
      applied?.close()
      route.current = null
    }
  }, [stream, track, adjusted, setting, output, devices, onAutoplay, setError])
  useEffect(() => {
    if (route.current) route.current.level(level.volume)
    else if (ref.current) ref.current.volume = Math.min(level.volume / 100, 1)
  }, [level.volume])
  return (
    <audio
      ref={ref}
      data-remote-audio
      autoPlay
      muted={muted || level.muted || level.volume === 0}
    />
  )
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
  const [output] = useState(() => new VoiceOutput())
  const [blocked, setBlocked] = useState(false)
  const players = useRef<HTMLDivElement>(null)
  const waiting = useRef(new Set<HTMLAudioElement>())
  const onAutoplay = useCallback((player: HTMLAudioElement, waitingForGesture: boolean) => {
    if (waitingForGesture) waiting.current.add(player)
    else waiting.current.delete(player)
    setBlocked(waiting.current.size > 0)
  }, [])
  const resume = useCallback(() => {
    const elements = players.current?.querySelectorAll('audio') ?? []
    for (const el of elements) {
      if (!el.srcObject) continue
      void Promise.all([output.resume(), el.play()]).then(
        () => onAutoplay(el, false),
        (e: unknown) => {
          if (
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
        {audibleStreams(streams, silenced, deafened).map(({ key, stream, muted }) => (
          <RemoteAudio
            key={key}
            stream={stream}
            muted={muted}
            output={output}
            devices={place.account.voiceDevices}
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
