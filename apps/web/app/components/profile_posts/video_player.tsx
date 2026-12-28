'use client'

import { useEffect, useState } from 'react'
import { holdMedia } from '../../lib/voice_note/playback'
import { Covered } from '../covered'
import { VoicePlayer } from '../voice_note/player'

// The URL belongs only to this reveal. Never show the previous attachment
// while waiting for the effect to run for its replacement.
export function useObjectUrl(blob: Blob | null) {
  const [local, setLocal] = useState<{ blob: Blob; url: string } | null>(null)
  useEffect(() => {
    if (!blob) return setLocal(null)
    const url = URL.createObjectURL(blob)
    setLocal({ blob, url })
    return () => URL.revokeObjectURL(url)
  }, [blob])
  return local?.blob === blob ? local.url : undefined
}

// Native audio controls have no caption display. Give both players a readable
// transcript of the plain WebVTT cues, omitting cue IDs and timestamps.
export function Transcript({ captions }: { captions: string }) {
  const text = captions
    .replace(/\r\n?/g, '\n')
    .split(/\n{2,}/)
    .flatMap(block => {
      const lines = block.split('\n')
      const timing = lines.findIndex(line => line.includes('-->'))
      return timing < 0 ? [] : lines.slice(timing + 1)
    })
    .join('\n')
    .trim()
  if (!text) return null
  return (
    <details className="min-w-0 text-sm">
      <summary className="min-h-11 cursor-pointer font-medium text-primary">Transcript</summary>
      <Covered as="p" what="status" dir="auto" look="whitespace-pre-wrap wrap-anywhere">
        {text}
      </Covered>
    </details>
  )
}

export function NativePlayer({
  kind,
  src,
  dimensions,
  poster,
  alt,
  track,
  captions,
  onError,
}: {
  kind: 'video' | 'audio'
  src: string
  dimensions?: { width: number; height: number; duration_ms?: number }
  poster?: string
  alt: string
  track?: string
  captions: string
  onError: () => void
}) {
  const cues = track && (
    <track
      kind="captions"
      label="Captions"
      srcLang="und"
      src={track}
      default
      onError={event => event.stopPropagation()}
    />
  )
  return (
    <>
      {kind === 'video' ? (
        <video
          ref={holdMedia}
          src={src}
          poster={poster}
          width={dimensions?.width}
          height={dimensions?.height}
          aria-label={alt || 'Video attached to this post'}
          controls
          playsInline
          preload="none"
          className="block h-auto max-h-80 min-h-24 w-full min-w-0 max-w-full rounded-lg bg-surface-container-lowest object-contain"
          onError={onError}
        >
          {cues}
        </video>
      ) : (
        <VoicePlayer
          src={src}
          label={alt || 'Audio attached to this post'}
          durationMs={dimensions?.duration_ms}
          track={cues}
          onError={onError}
        />
      )}
      {captions && <Transcript captions={captions} />}
    </>
  )
}
