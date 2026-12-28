'use client'
import { placeholderUrl } from '../../lib/thumbhash'
import { IconButton } from '../controls'
import { Name } from '../name'
import { instanceName, notAName } from '../../lib/names'
import { altText } from '../../lib/alt_text'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'

import { useAccount } from '../../lib/client/react'

import { useEffect, useState } from 'react'
import { Download } from 'lucide-react'
import { useMask, useStore } from '../../lib/store'
import { peerChat } from '../../lib/actions/p2p_chat'
import { fmtSize } from '../../lib/bytes'
import { audioHint, downloadName, kindOf, PREVIEW_MAX } from '../../lib/sniff'
import { type FileView } from '../../lib/p2p/app'
import type { Attachment } from '../../lib/p2p/content'
import { FILE_EXPIRED_TEXT } from '../../lib/p2p/file_expiry'
import { AUTO_PAUSED_TEXT } from '../../lib/p2p/dm'
import { SpoilerCover, SpoilerImage, useSpoilersOpen } from '../markdown_message'
import { FileCard } from '../file_card'
import { cardMenu, fileKind, pct, sendingTo } from '../../lib/file_card'
import { ViewableImage } from '../media_lightbox'
import { VideoAttachment } from '../video_attachment'
import { VoicePlayer } from '../voice_note/player'
import { Masked } from '../ui'
import { useInstanceLabel } from '../instance_badge'
import { Row, Stack } from '../layout'

// P2P attachments in messages and in the composer. What a file is shown as comes from its
// stored bytes only (sniff.ts): images, video and audio play inline, everything else (SVG and
// HTML included) is offered as a download under a safe name.

const fmtDur = (ms: number) => {
  const s = Math.round(ms / 1000)
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`
}

// The content-addressed store has only the bytes. It classifies WebM
// and MP4 as video. An attachment can select the audio player for these
// already recognized containers, without changing the stored type.
function tileKind(att: Attachment, v: FileView | undefined) {
  const kind = v?.state === 'done' && v.type ? kindOf(v.type) : null
  return kind === 'video' && audioHint(att.name, att.mime) ? 'audio' : kind
}

export const statusText = (v: FileView | undefined) => {
  if (!v) return null
  switch (v.state) {
    case 'downloading':
      return `Downloading ${pct(v)}%`
    case 'removed':
      return 'Removed'
    case 'failed':
      return v.error ?? "Couldn't download"
    case 'done':
      return null
    default:
      if (v.paused) return AUTO_PAUSED_TEXT[v.paused]
      return v.holders > 0
        ? `Available from ${v.holders} online ${v.holders === 1 ? 'member' : 'members'}`
        : 'Unavailable right now: nobody who has this file is online'
  }
}

function useThumb(thumb: string | undefined) {
  const identity = useP2pApp()!
  const { p2pFiles } = identity

  const [url, setUrl] = useState<string | null>(null)
  useEffect(() => {
    let live = true
    void p2pFiles.thumb(thumb).then(u => live && setUrl(u))
    return () => {
      live = false
    }
  }, [thumb])
  return url
}

function useFileUrl(h: string, ready: boolean) {
  const identity = useP2pApp()!
  const { p2pFiles } = identity

  const [held, setHeld] = useState<{
    files: typeof p2pFiles
    h: string
    url: string | null
  } | null>(null)
  useEffect(() => {
    if (!ready) return setHeld(null)
    let live = true
    void p2pFiles.url(h).then(url => live && setHeld({ files: p2pFiles, h, url }))
    return () => {
      live = false
      p2pFiles.unuse(h)
    }
  }, [h, ready, p2pFiles])
  return ready && held?.files === p2pFiles && held.h === h ? held.url : null
}

function Tile({
  att,
  canFetch,
  own,
  message,
  index,
}: {
  att: Attachment
  canFetch: boolean
  own: boolean
  message?: string
  index: number
}) {
  const identity = useP2pApp()!
  const { p2pFiles } = identity

  const acct = useAccount()

  const v = useP2p(s => s.files[att.h])
  const textOnly = useStore(s => !s.settings.asset_uploads && !s.settings.p2p_attachments)
  const previews = useStore(s => s.settings.asset_previews)
  const done = v?.state === 'done'
  const kind = tileKind(att, v)
  const url = useFileUrl(
    att.h,
    !textOnly && kind !== null && (kind !== 'audio' || (previews && att.size <= PREVIEW_MAX))
  )
  const { label } = useInstanceLabel()
  const streamer = useStore(s => s.streamer)
  const jpeg = useThumb(!done && !streamer ? att.thumb : undefined)
  const kept = useThumb(done && !streamer ? att.thumb : undefined)
  const hashed = streamer ? null : placeholderUrl(att.th)
  const thumb = jpeg ?? (done ? null : hashed)
  const placeholder = kept ?? (done ? hashed : null)
  useEffect(() => {
    if (!textOnly) p2pFiles.watch(att)
  }, [att, textOnly])

  if (textOnly)
    return (
      <p className="msg-part text-xs text-on-surface-variant italic">
        Attachment hidden: <Name of={instanceName(label)} /> is text only
      </p>
    )
  return (
    <TileView
      att={att}
      canFetch={canFetch}
      own={own}
      message={message}
      index={index}
      v={v}
      placeholder={placeholder}
      url={url}
      thumb={thumb}
      save={() => void p2pFiles.save(att)}
      get={() => peerChat.forIdentity(identity).startDownload(att, acct)}
      cancel={() => void p2pFiles.cancel(att.h)}
      live={src => p2pFiles.liveUrl(att.h) === src}
    />
  )
}

// A P2P attachment as its state `v` shows it, with `url` the stored file once it plays inline
// and `thumb` its checked preview. An image opens in the viewer with the others of its
// `message`'s group, `index` being its place among the message's attachments.
export function TileView({
  att,
  canFetch,
  own,
  message,
  index = 0,
  v,
  placeholder = null,
  url,
  thumb,
  save,
  get,
  cancel,
  live = () => true,
}: {
  att: Attachment
  canFetch: boolean
  own: boolean
  message?: string
  index?: number
  v: FileView | undefined
  // The checked preview of a stored image, shown in the viewer while the image loads.
  placeholder?: string | null
  url: string | null
  thumb: string | null
  save: () => void
  get: () => void
  cancel: () => void
  // Whether `src` is the stored file's live URL now.
  live?: (src: string) => boolean
}) {
  // Shown cleaned like the saved name: no direction overrides or control characters.
  const clean = downloadName(att.name)
  const name = useMask(own)(clean)
  const [revealed, setRevealed] = useState(false)
  const done = v?.state === 'done'
  const kind = tileKind(att, v)
  const always = useSpoilersOpen()
  const hidden = !!att.spoiler && !revealed && !always
  const status = statusText(v)
  const busy = v?.state === 'downloading'
  // A file of ours on its way to the people fetching it now.
  const out = own && v?.out ? v.out : null
  // Under a picture, a video or a player, which have no bar of their own.
  const going = out && (
    <p data-p2p-out className="msg-part-loose text-xs text-on-surface-variant tabular-nums">
      {sendingTo(out.to)} {pct(out)}%
    </p>
  )
  const canGet = canFetch && !done && !busy && v?.state !== 'removed' && !!v && v.holders > 0

  const caption = (
    <Row as="span" gap="sm" look="msg-part" place="max-w-full">
      <span className="max-w-60 truncate text-xs text-on-surface-variant">
        <Masked text={clean} own={own} />
      </span>
      <span className="shrink-0 text-xs text-on-surface-variant tabular-nums">
        {fmtSize(att.size)}
      </span>
      <IconButton
        icon={Download}
        label="Save"
        tooltip={notAName(`Save ${name}`)}
        size="sm"
        onClick={save}
      />
    </Row>
  )

  const card = {
    name: clean,
    own,
    fileMask: false,
    kind: fileKind(clean, att.mime),
    size: att.size,
    detail: att.dur !== undefined ? ` · ${fmtDur(att.dur)}` : undefined,
    dashed: true,
    primary: done
      ? { label: 'Save' as const, onClick: save }
      : { label: 'Download' as const, onClick: get, disabled: !canGet },
    menu: { download: done ? save : canGet ? get : null, link: null },
  }

  if (hidden) {
    if (kind === 'image' && url)
      return (
        <div data-file-spoiler>
          <SpoilerImage src={url} onReveal={() => setRevealed(true)} />
        </div>
      )
    return (
      <div data-file-spoiler>
        <SpoilerCover title="Click to reveal" onReveal={() => setRevealed(true)} />
      </div>
    )
  }

  if (done && url && kind === 'image')
    return (
      <ViewableImage
        message={message}
        index={index}
        item={{
          src: url,
          name: clean,
          own,
          fileMask: false,
          size: att.size,
          w: att.w,
          h: att.h_px,
          placeholder,
          alt: altText(att.alt),
        }}
        menu={cardMenu(clean, { ...card, progress: null })}
        width={att.w}
        height={att.h_px}
        className="h-auto max-h-80 w-auto max-w-full rounded-xl"
        data={{ 'data-p2p-file': att.h }}
      >
        {caption}
        {going}
      </ViewableImage>
    )

  const stored = (
    <p className="msg-part-loose text-xs text-on-surface-variant">
      {v?.tooBig
        ? 'Stored on this device. Too large to show here: save it to view.'
        : 'Stored on this device'}
    </p>
  )

  if (done && url && kind === 'video')
    return (
      <VideoAttachment
        src={url}
        name={clean}
        own={own}
        fileMask={false}
        primary={card.primary}
        menu={card.menu}
        w={att.w}
        h={att.h_px}
        remember={{ key: `p2p:${att.h}`, live }}
        data={{ 'data-p2p-file': att.h }}
        fallback={
          <FileCard
            {...card}
            data={{ 'data-p2p-file': att.h, 'data-state': 'done' }}
            progress={out ? { got: out.got, total: out.total } : null}
            leaving={out ? sendingTo(out.to) : undefined}
          >
            {stored}
          </FileCard>
        }
      />
    )

  if (done && url && kind === 'audio')
    return (
      <VoicePlayer
        src={url}
        durationMs={att.dur}
        card={{
          ...card,
          kind: 'audio',
          data: { 'data-p2p-file': att.h },
          progress: out ? { got: out.got, total: out.total } : null,
          leaving: out ? sendingTo(out.to) : undefined,
        }}
      />
    )

  return (
    <FileCard
      {...card}
      data={{ 'data-p2p-file': att.h, 'data-state': v?.state ?? 'none' }}
      progress={
        busy && v ? { got: v.got, total: v.total } : out ? { got: out.got, total: out.total } : null
      }
      leaving={out ? sendingTo(out.to) : undefined}
      onCancel={busy ? cancel : undefined}
      preview={
        thumb && (
          <img
            src={thumb}
            alt=""
            aria-hidden
            className="max-h-40 max-w-60 rounded-lg object-contain"
          />
        )
      }
    >
      {status && !busy && (
        <p
          data-file-status
          className={`msg-part-loose text-xs ${v?.state === 'failed' ? 'text-error' : 'text-on-surface-variant'}`}
        >
          {status}
        </p>
      )}
      {done && (kind === null || v.tooBig) && stored}
    </FileCard>
  )
}

// `own`: files you sent, whose names are never masked for you. `message`: the message they are
// attached to, whose group their images open with in the viewer.
export function AttachmentList({
  att,
  canFetch,
  own = false,
  message,
  expired = false,
}: {
  att: Attachment[]
  canFetch: boolean
  own?: boolean
  message?: string
  // The room no longer keeps the files of this message.
  expired?: boolean
}) {
  if (!att.length) return null
  if (expired)
    return (
      <Stack gap="2xs">
        {att.map(a => (
          <p
            key={a.h}
            data-file-expired
            className="msg-part text-xs text-on-surface-variant italic"
          >
            {FILE_EXPIRED_TEXT}
          </p>
        ))}
      </Stack>
    )
  return (
    <Stack gap="2xs">
      {att.map((a, i) => (
        <Tile key={a.h} att={a} canFetch={canFetch} own={own} message={message} index={i} />
      ))}
    </Stack>
  )
}
