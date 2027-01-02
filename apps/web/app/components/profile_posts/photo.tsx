'use client'

import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from 'react'
import {
  AudioLines,
  EyeOff,
  ImagePlus,
  Image as ImageIcon,
  Trash2,
  Undo2,
  Video,
} from 'lucide-react'
import { altText } from '../../lib/alt_text'
import { useAccount, useStore } from '../../lib/client/react'
import { fmtSize } from '../../lib/bytes'
import { constant } from '../../lib/place/live'
import { useLive } from '../../lib/place/react'
import {
  mayPreview,
  photoExpiry,
  photoTypes,
  type PhotoChange,
} from '../../lib/profile_posts/photo'
import type { Post, PostSource } from '../../lib/profile_posts/model'
import { socialAccess } from '../../lib/profile_posts/social_access'
import { useMask } from '../../lib/store'
import { fmtDuration } from '../../lib/voice_layout'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Loaded, useRequest } from '../loaded'
import { HostedPicker } from './media_picker'
import { HostedPlayer } from './video'
import { useObjectUrl } from './video_player'

type PhotoProps = { source: PostSource; post: Post }
const noPolicy = constant(null)

function Unavailable() {
  return (
    <p role="status" className="text-xs text-on-surface-variant">
      Photo unavailable.
    </p>
  )
}

function LocalPhoto({ blob, alt }: { blob: Blob; alt: string }) {
  const [failed, fail] = useState(false)
  const url = useObjectUrl(failed ? null : blob)
  if (failed) return <Unavailable />
  return (
    url && (
      <img
        src={url}
        alt={alt || 'Photo attached to this post'}
        className="max-h-80 max-w-full self-start rounded-lg object-contain"
        decoding="async"
        draggable={false}
        onError={() => fail(true)}
      />
    )
  )
}

function Revealed({ source, post }: PhotoProps) {
  const mask = useMask(post.author === source.viewer)
  const alt = post.image && 'revision' in post.image ? mask(altText(post.image.alt) ?? '') : ''
  const load = useRequest(signal => source.preview(post, signal).catch(() => null), [source, post])
  return (
    <Loaded load={load} what="the photo" skeleton={<p role="status">Loading photo…</p>}>
      {blob => (blob ? <LocalPhoto blob={blob} alt={alt} /> : <Unavailable />)}
    </Loaded>
  )
}

function Reveal({ source, post }: PhotoProps) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const personal = source.kind === 'hosted' && !!source.viewer
  const policy = useLive(personal ? socialAccess(account) : noPolicy)
  const grant = useStore(s =>
    !source.viewer && source.server ? s.guestGrants[source.server] : null
  )
  const scope = useMemo(() => ({ session, source }), [session, source, policy, grant])
  const [revealed, show] = useState<{ scope: typeof scope; post: Post } | null>(null)
  const media = post.media
  const kind = media?.kind ?? 'photo'
  const title = kind === 'photo' ? 'Photo' : kind === 'video' ? 'Video' : 'Audio'
  const icon = kind === 'photo' ? ImageIcon : kind === 'video' ? Video : AudioLines
  const details = useId()
  const open = revealed?.scope === scope && (!!media || revealed.post === post) && !session.aborted
  const expires = photoExpiry(post)
  const [expired, expire] = useState(false)
  useEffect(() => {
    if (expires === null) return
    return account.time.after(Math.max(0, expires - account.time.now()), () => expire(true))
  }, [account, expires])
  useEffect(() => {
    if (!open) return
    const close = () => show(null)
    const hidden = () => {
      if (document.visibilityState !== 'visible') close()
    }
    session.addEventListener('abort', close)
    document.addEventListener('visibilitychange', hidden)
    return () => {
      session.removeEventListener('abort', close)
      document.removeEventListener('visibilitychange', hidden)
    }
  }, [session, open])
  if (expired || session.aborted) return null
  if (
    policy &&
    (!policy.profile_posts ||
      !policy.post_media ||
      (kind === 'video' && !policy.post_video) ||
      (kind === 'audio' && !policy.post_audio))
  )
    return null
  return (
    <Stack gap="xs" place="min-w-0">
      <Row gap="xs" wrap>
        <Button
          icon={open ? EyeOff : icon}
          variant={media && !open ? 'tonal' : 'text'}
          place="min-w-0 max-w-full"
          disabled={personal && !policy}
          aria-expanded={open}
          aria-describedby={expires !== null ? details : undefined}
          onClick={() => show(open ? null : { scope, post })}
        >
          {open ? 'Hide' : 'Show'} {kind}
        </Button>
        {expires !== null && (
          <span id={details} className="min-w-0 text-xs wrap-anywhere text-on-surface-variant">
            {media && (
              <>
                {media.duration_ms > 0 && fmtDuration(Math.ceil(media.duration_ms / 1000)) + ' · '}
                {fmtSize(media.size)} · {media.captions && 'Captions · '}
              </>
            )}
            {title} expires {new Date(expires).toLocaleString()}
          </span>
        )}
      </Row>
      {open &&
        (media ? (
          <HostedPlayer source={source} post={post} />
        ) : (
          <Revealed source={source} post={post} />
        ))}
    </Stack>
  )
}

export function PostPhoto({ source, post }: PhotoProps) {
  const account = useAccount()
  const revision = useLive(source.revision)
  const allowed = useStore(s => mayPreview(s, source.kind, source.viewer, post, account.time.now()))
  if (!allowed || !source.imagesEnabled(post.author)) return null
  const file = post.media ?? post.image
  if (!file) return null
  // A routine timeline refresh can replace the post object during playback.
  // Require a new reveal when the attachment or its reading context changes.
  const key = JSON.stringify([
    revision,
    source.viewer,
    source.server,
    post.author,
    post.id,
    post.edited,
    post.audience,
    post.media?.kind,
    'revision' in file ? file.revision : file.id,
    post.media?.poster?.revision,
    photoExpiry(post),
  ])
  return <Reveal key={key} source={source} post={post} />
}

export function PhotoPicker(props: {
  source: PostSource
  children?: ReactNode
  original?: Post
  value: PhotoChange
  choose: (value: PhotoChange, recorded?: boolean) => void
  max: number
  busy: boolean
}) {
  if (props.source.kind === 'hosted') return <HostedPicker {...props} />
  return <PeerPicker {...props} />
}

function PeerPicker({
  source,
  original,
  value,
  choose,
  max,
  busy,
}: Parameters<typeof PhotoPicker>[0]) {
  const input = useRef<HTMLInputElement>(null)
  const has = !!value || (value === undefined && !!original?.image)
  if (!max && !original?.image && !value) return null
  return (
    <Stack gap="xs">
      {value === undefined && original?.image && <PostPhoto source={source} post={original} />}
      {value && (
        <p role="status" className="text-sm">
          Photo selected · {fmtSize(value.size)}
        </p>
      )}
      {value === null && (
        <p role="status" className="text-sm">
          Photo will be removed.
        </p>
      )}
      <Row gap="xs" wrap>
        {!!max && (
          <>
            <input
              ref={input}
              type="file"
              accept={photoTypes(source.kind).join(',')}
              aria-label="Post photo"
              hidden
              disabled={busy}
              onChange={event => {
                const file = event.currentTarget.files?.[0]
                event.currentTarget.value = ''
                if (file) choose(file)
              }}
            />
            <Button icon={ImagePlus} disabled={busy} onClick={() => input.current?.click()}>
              {has ? 'Replace photo' : 'Add photo'}
            </Button>
          </>
        )}
        {has && (
          <Button
            icon={Trash2}
            variant="danger"
            disabled={busy}
            onClick={() => choose(original?.image ? null : undefined)}
          >
            Remove photo
          </Button>
        )}
        {original?.image && value !== undefined && (
          <Button icon={Undo2} disabled={busy} onClick={() => choose(undefined)}>
            Keep original photo
          </Button>
        )}
      </Row>
      {!!max && (
        <p className="text-xs text-on-surface-variant">
          Static JPEG or PNG up to 25 MiB and 40 megapixels. The post stores only a thumbnail up to
          160 pixels and 6 KiB.
        </p>
      )}
    </Stack>
  )
}
