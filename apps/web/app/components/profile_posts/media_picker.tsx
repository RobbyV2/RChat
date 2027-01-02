'use client'

import { useRef, useState } from 'react'
import { Captions, ImagePlus, Paperclip, Trash2, Undo2, type LucideIcon } from 'lucide-react'
import { ALT_MAX, cleanAlt } from '../../lib/alt_text'
import { fmtSize } from '../../lib/bytes'
import { useAccount, useStore } from '../../lib/client/react'
import { useLive } from '../../lib/place/react'
import {
  attachmentDetails,
  detailsProblem,
  HOSTED_MAX,
  mayAttach,
  MEDIA_MAX,
  mediaKind,
  mediaTypes,
  MIB,
  photoTypes,
  withPostAttachment,
  type PhotoChange,
  type PostDraft,
} from '../../lib/profile_posts/photo'
import { useSocialAccess } from '../../lib/profile_posts/social_access'
import { Button, TextArea } from '../controls'
import { Row, Stack } from '../layout'
import { FieldError } from '../ui'
import { VoiceRecorder } from '../voice_note/recorder'
import { PostPhoto, type PhotoPicker } from './photo'

type Props = Parameters<typeof PhotoPicker>[0] & { replyTo?: string }
const photos = photoTypes('hosted')

export function usePostDraft(initial = '') {
  const [draft, edit] = useState<PostDraft>({ body: initial })
  const write = (body: string) => edit(({ photo }) => ({ body, photo }))
  const choose = (file: PhotoChange, recorded = false) =>
    edit(current => withPostAttachment(current, file, recorded))
  return { body: draft.body, write, photo: draft.photo, choose }
}

function FileButton({
  label,
  accept,
  icon,
  busy,
  select,
}: {
  label: string
  accept: string
  icon: LucideIcon
  busy: boolean
  select: (file: File) => void
}) {
  const input = useRef<HTMLInputElement>(null)
  return (
    <>
      <input
        ref={input}
        type="file"
        hidden
        aria-label={label}
        accept={accept}
        disabled={busy}
        onChange={event => {
          const file = event.currentTarget.files?.[0]
          event.currentTarget.value = ''
          if (file) select(file)
        }}
      />
      <Button
        icon={icon}
        place="min-w-0 max-w-full"
        disabled={busy}
        onClick={() => input.current?.click()}
      >
        {label}
      </Button>
    </>
  )
}

function Selected({
  file,
  busy,
  max,
  choose,
}: Pick<Props, 'busy' | 'max' | 'choose'> & { file: File }) {
  const draft = attachmentDetails(file)
  const details = useLive(draft)
  const { alt = '', captions, poster } = details
  const count = Array.from(cleanAlt(alt)).length
  const kind = mediaKind(file.type)
  const update = (patch: Partial<typeof details>) => {
    draft.set(old => ({ ...old, ...patch }))
    choose(file)
  }
  return (
    <Stack gap="xs" place="min-w-0">
      <p role="status" className="text-sm wrap-anywhere">
        {kind === 'audio' ? 'Audio' : kind === 'video' ? 'Video' : 'Photo'} selected ·{' '}
        {fmtSize(file.size)}
        {poster && ' · Poster'}
        {captions && ' · Captions'}
      </p>
      <TextArea
        label="Description (alt text)"
        value={alt}
        rows={2}
        dir="auto"
        resize="y"
        disabled={busy}
        wrong={count > ALT_MAX}
        onChange={event => update({ alt: event.target.value })}
      />
      {count > ALT_MAX - 50 && (
        <p role="status" className="text-xs text-on-surface-variant">
          {count} / {ALT_MAX} characters
        </p>
      )}
      {kind && (
        <>
          <Row gap="xs" wrap>
            {kind === 'video' && (
              <FileButton
                label={poster ? 'Replace poster' : 'Add poster'}
                icon={ImagePlus}
                accept={photos.join(',')}
                busy={busy}
                select={poster => update({ poster })}
              />
            )}
            {poster && (
              <Button
                icon={Trash2}
                variant="danger"
                place="min-w-0 max-w-full"
                disabled={busy}
                onClick={() => update({ poster: undefined })}
              >
                Remove poster
              </Button>
            )}
            <FileButton
              label={captions ? 'Replace captions' : 'Add captions'}
              icon={Captions}
              accept=".vtt,text/vtt"
              busy={busy}
              select={captions => update({ captions })}
            />
            {captions && (
              <Button
                icon={Trash2}
                variant="danger"
                place="min-w-0 max-w-full"
                disabled={busy}
                onClick={() => update({ captions: undefined })}
              >
                Remove captions
              </Button>
            )}
          </Row>
          <p className="text-xs wrap-anywhere text-on-surface-variant">
            {kind === 'video' && 'Use a still photo for the poster. '}
            Captions must be plain WebVTT up to 64 KiB. Recordings may include location details.
          </p>
        </>
      )}
      <FieldError message={detailsProblem(details, kind, max)} />
    </Stack>
  )
}

export function HostedPicker({
  source,
  original,
  value,
  choose,
  max,
  busy,
  replyTo,
  children,
}: Props) {
  const account = useAccount()
  const policy = useSocialAccess()
  const photosEnabled = useStore(s => mayAttach(s, policy, null))
  const video = useStore(s => mayAttach(s, policy, 'video'))
  const audio = useStore(s => mayAttach(s, policy, 'audio'))
  const canAdd = max > 0 && photosEnabled && (!replyTo || audio)
  const previous = original?.media ?? original?.image
  const has = !!value || (value === undefined && !!previous)
  if (!canAdd && !previous && !value && !children) return null
  const types = [
    ...photos,
    ...(video ? mediaTypes('video') : []),
    ...(audio ? mediaTypes('audio') : []),
  ]
  const select = (file: File, recorded = false) => {
    attachmentDetails(file).set({ session: account.lifetime.sessionMark() })
    choose(file, recorded)
  }
  return (
    <Stack gap="xs" place={replyTo && value ? 'min-w-0 w-full' : 'min-w-0'}>
      {value === undefined && original && previous && <PostPhoto source={source} post={original} />}
      {value &&
        (canAdd && types.includes(value.type) ? (
          <Selected file={value} max={max} busy={busy} choose={choose} />
        ) : (
          <FieldError message="This attachment is unavailable. Remove it to continue." />
        ))}
      {value === null && (
        <p role="status" className="text-sm">
          Attachment will be removed.
        </p>
      )}
      <Row gap="xs" wrap role="group" aria-label={replyTo ? 'Reply attachment' : 'Add to post'}>
        {canAdd && !replyTo && (
          <FileButton
            label={has ? 'Replace attachment' : 'Add attachment'}
            icon={Paperclip}
            accept={types.join(',')}
            busy={busy}
            select={select}
          />
        )}
        {canAdd && audio && !has && (
          <VoiceRecorder
            key={JSON.stringify([
              account.renderKey,
              source.viewer,
              source.server,
              original?.id,
              replyTo,
            ])}
            maxBytes={Math.min(max, MEDIA_MAX)}
            disabled={busy}
            onRecorded={file => select(file, true)}
          />
        )}
        {has && (
          <Button
            icon={Trash2}
            variant="danger"
            place="min-w-0 max-w-full"
            disabled={busy}
            onClick={() => choose(previous ? null : undefined)}
          >
            Remove attachment
          </Button>
        )}
        {previous && value !== undefined && (
          <Button
            icon={Undo2}
            place="min-w-0 max-w-full"
            disabled={busy}
            onClick={() => choose(undefined)}
          >
            Keep original attachment
          </Button>
        )}
        {children}
      </Row>
      {replyTo && value && (
        <p className="text-xs text-on-surface-variant">
          Recordings expire after 24 hours. The text stays.
        </p>
      )}
      {canAdd && !replyTo && (
        <p className="text-xs wrap-anywhere text-on-surface-variant">
          Static JPEG, PNG or WebP up to {Math.min(max, HOSTED_MAX) / MIB} MiB and 24 megapixels.
          {(audio || video) &&
            ' ' +
              (audio ? 'MP4, WebM or MP3' : 'MP4 or WebM') +
              ' up to ' +
              Math.min(max, MEDIA_MAX) / MIB +
              ' MiB.'}{' '}
          Attachments expire after 24 hours. The text stays.
        </p>
      )}
    </Stack>
  )
}
