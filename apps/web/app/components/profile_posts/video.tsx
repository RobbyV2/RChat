'use client'

import { useEffect, useMemo, useState } from 'react'
import { altText } from '../../lib/alt_text'
import { useClock } from '../../lib/client/react'
import type { Post, PostSource } from '../../lib/profile_posts/model'
import { hostedPoster, hostedStream } from '../../lib/profile_posts/video'
import { useMask } from '../../lib/store'
import { Loaded, Refreshed, useAccountWork } from '../loaded'
import { NativePlayer, Transcript, useObjectUrl } from './video_player'

type Media = NonNullable<Post['media']>

// A poster is a separate upload and can expire while the video is playing.
function usePoster(blob: Blob | null, expires?: number) {
  const clock = useClock()
  const [expired, expire] = useState(false)
  useEffect(() => {
    if (!blob || !expires) return
    return clock.after(Math.max(0, expires * 1000 - clock.now()), () => expire(true))
  }, [blob, expires, clock])
  return useObjectUrl(!expired && expires && expires * 1000 > clock.now() ? blob : null)
}

function Player({
  media,
  own,
  stream,
  poster,
}: {
  media: Media
  own: boolean
  stream: Blob
  poster: Blob | null
}) {
  const mask = useMask(own)
  const [failed, fail] = useState(false)
  const captions = mask(media.captions ?? '')
  const cues = useMemo(
    () => (captions ? new Blob([captions], { type: 'text/vtt' }) : null),
    [captions]
  )
  const src = useObjectUrl(failed ? null : stream)
  const cover = usePoster(failed ? null : poster, media.poster?.expires_at)
  const track = useObjectUrl(failed ? null : cues)
  if (failed)
    return (
      <>
        <p role="status" className="text-sm text-on-surface-variant">
          This browser couldn’t play the {media.kind}.
        </p>
        {captions && <Transcript captions={captions} />}
      </>
    )
  if (!src) return null
  return (
    <NativePlayer
      kind={media.kind === 'audio' ? 'audio' : 'video'}
      src={src}
      dimensions={media}
      poster={cover}
      track={track}
      captions={captions}
      alt={mask(altText(media.alt) ?? '')}
      onError={() => fail(true)}
    />
  )
}

// Mounted only after the reader chooses Show. Both requests go through the
// post's current access checks, including its server context.
export function HostedPlayer({ source, post }: { source: PostSource; post: Post }) {
  const media = post.media
  const [load] = useAccountWork(
    (account, signal) => hostedStream(account, post, signal, source.server).catch(() => null),
    // Keep the same local file when the timeline refreshes unchanged media.
    [source, post.author, post.id, media?.revision]
  )
  // A slow or unavailable poster mustn't hold up the recording.
  const [poster] = useAccountWork(
    (account, signal) =>
      media?.kind === 'video' && media.poster
        ? hostedPoster(account, post, signal, source.server).catch(() => null)
        : Promise.resolve(null),
    [source, post.author, post.id, media?.revision, media?.poster?.revision]
  )
  if (!media) return null
  return (
    <Loaded
      load={load}
      what={'the ' + media.kind}
      skeleton={<p role="status">Loading {media.kind}…</p>}
    >
      {stream =>
        stream ? (
          <Refreshed load={poster} known={null}>
            {cover => (
              <Player
                media={media}
                own={source.viewer === post.author}
                stream={stream}
                poster={cover}
              />
            )}
          </Refreshed>
        ) : (
          <p role="status" className="text-sm text-on-surface-variant">
            This {media.kind} is unavailable.
          </p>
        )
      }
    </Loaded>
  )
}
