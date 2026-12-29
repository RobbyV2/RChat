'use client'

import { useContext, useEffect, useState } from 'react'
import {
  Eye,
  EyeOff,
  File as FileIcon,
  Loader2,
  Mic,
  Server,
  Share2,
  Waypoints,
  X,
} from 'lucide-react'
import { describableFile } from '../lib/alt_text'
import type { UploadMode } from '../lib/attachments'
import { fmtSize } from '../lib/bytes'
import { FUNCTIONAL } from '../lib/motion/functional'
import {
  attachDraftRecording,
  hasAttachmentSlot,
  type Compose,
  type DraftFile,
} from '../lib/place/composer'
import { useAccount } from '../lib/client/react'
import { isHosted } from '../lib/place/place'
import { FileAndVoiceButton, type ExtraTools } from './voice_note/attach'
import { useLive, usePlace } from '../lib/place/react'
import { downloadName, isVoiceNote } from '../lib/sniff'
import { SnippetContext } from './snippet_context'
import { AltField } from './alt_text'
import { Chip, IconButton } from './controls'
import { Inset, Row, Stack, Surface } from './layout'
import { useUploadHint } from './upload_expiry'
import { notAName } from '../lib/names'

const modeTitle = (mode: UploadMode, switchable: boolean, hint: string) => {
  const what =
    mode === 'p2p'
      ? 'P2P: hosted from your browser while you are online, no size limit'
      : `Server: uploaded to the server, ${hint}`
  return switchable ? `${what}. Click for ${mode === 'p2p' ? 'server upload' : 'P2P'}` : what
}

function useThumb(compose: Compose, f: DraftFile) {
  const [url, setUrl] = useState<string | null>(null)
  const ready = f.status?.kind === 'ready'
  useEffect(() => {
    let live = true
    void compose.thumbOf(f.id).then(u => live && setUrl(u))
    return () => {
      live = false
    }
  }, [compose, f.id, ready])
  return url
}

function FileCard({ compose, f, peer }: { compose: Compose; f: DraftFile; peer: boolean }) {
  const place = usePlace()
  const hint = useUploadHint(place?.kind === 'hostedServer' ? place.server : null)
  const thumb = useThumb(compose, f)
  const { mode, status } = f
  const name = downloadName(f.file.name)
  const voice = isVoiceNote(name) && f.file.type.startsWith('audio/')
  const Icon = voice ? Mic : FileIcon
  return (
    <Surface
      data-pending-file
      pad="xs"
      gap="2xs"
      tone="base"
      radius="lg"
      look={`border ${peer ? 'border-dashed border-tertiary/60' : 'border-outline-variant'}`}
    >
      <Row gap="xs">
        <span className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-surface-container-highest">
          {thumb ? (
            <img src={thumb} alt="" aria-hidden className="size-full rounded-lg object-cover" />
          ) : (
            <Icon size={20} aria-hidden className={peer ? 'text-tertiary' : 'text-primary'} />
          )}
        </span>
        <Stack gap="none" place="flex-1">
          <span className="truncate text-xs" title={voice ? name : undefined}>
            {f.spoiler ? 'Spoiler · ' : ''}
            {voice ? 'Voice message' : name}
          </span>
          {status && (
            <Row as="span" gap="2xs">
              {status.kind === 'preparing' && (
                <Loader2
                  size={10}
                  className={`shrink-0 text-on-surface-variant ${FUNCTIONAL.spinSafe}`}
                />
              )}
              <span
                className={`min-w-0 text-2xs wrap-anywhere tabular-nums ${status.kind === 'failed' ? 'text-error' : 'text-on-surface-variant'}`}
              >
                {status.kind === 'failed'
                  ? status.why
                  : status.kind === 'ready'
                    ? fmtSize(status.bytes)
                    : `Preparing ${Math.floor(status.done * 100)}%`}
              </span>
            </Row>
          )}
        </Stack>
      </Row>
      <Row gap="2xs" wrap>
        {mode && (
          <Chip
            title={notAName(modeTitle(mode.now, mode.switchable, hint))}
            onClick={() => compose.toggleMode(f.id)}
            disabled={!mode.switchable}
            on={mode.now === 'p2p'}
            icon={mode.now === 'p2p' ? Share2 : Server}
          >
            {mode.now === 'p2p' ? 'P2P' : 'Server'}
          </Chip>
        )}
        <Row gap="2xs" place="ml-auto">
          <IconButton
            icon={f.spoiler ? EyeOff : Eye}
            label={f.spoiler ? 'Unmark spoiler' : 'Mark as spoiler'}
            size="sm"
            pressed={f.spoiler}
            onClick={() => compose.toggleSpoiler(f.id)}
          />
          <IconButton
            icon={X}
            label="Remove file"
            tone="filled-danger"
            size="sm"
            onClick={() => compose.detach(f.id)}
          />
        </Row>
      </Row>
    </Surface>
  )
}

// The files held with a draft, each with its switches and its description field.
export function ComposerFiles({ compose }: { compose: Compose }) {
  const { held, peer } = useLive(compose.files)
  if (!held.length) return null
  return (
    <Surface
      pad="2xs"
      tone="plain"
      radius="none"
      align="start"
      place="w-full overflow-x-auto"
      aria-label="Files to send"
    >
      <Row gap="sm" align="stretch">
        {held.map(f => (
          <div key={f.id} className="w-52 shrink-0">
            <Stack gap="2xs">
              <FileCard compose={compose} f={f} peer={peer} />
              {describableFile(f.file.name, f.file.type) && (
                <div data-alt-field className="contents">
                  <AltField compact value={f.alt} onChange={v => compose.describe(f.id, v)} />
                </div>
              )}
            </Stack>
          </div>
        ))}
        {peer && (
          <Inset
            title="Sent peer-to-peer: stored on your devices and shared with the people in this conversation"
            as="span"
            row
            pad="xs"
            inset="chip"
            gap="2xs"
            look="rounded bg-tertiary-container text-2xs font-medium text-on-tertiary-container"
            place="shrink-0 self-end"
          >
            <Waypoints size={10} />
            P2P
          </Inset>
        )}
      </Row>
    </Surface>
  )
}

// Recording follows the same destination and permission gates as an attached file.
export function AttachButton({ compose, tools }: { compose: Compose; tools?: ExtraTools }) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const place = usePlace()
  const peer = place && !isHosted(place) ? place.app : null
  const { key, listKey } = useLive(compose.state)
  const files = useLive(compose.files)
  const { add, disabledReason } = files
  const snippets = useContext(SnippetContext)
  if (key === null || (!add && !snippets && !disabledReason && !tools)) return null
  const current = () =>
    !session.aborted &&
    (!peer || (peer.isCurrent() && account.identities.viewed() === peer)) &&
    compose.state.get().key === key
  return (
    <FileAndVoiceButton
      key={JSON.stringify([account.renderKey, peer?.localId, listKey, key])}
      snippets={snippets}
      many={add === 'many'}
      filesOff={!add}
      disabledReason={disabledReason}
      tools={tools}
      canRecord={hasAttachmentSlot(files)}
      maxBytes={files.recordingBytes}
      select={chosen => {
        if (current() && compose.files.get().add) compose.attach(chosen)
      }}
      recorded={file => {
        if (!current() || !attachDraftRecording(compose, key, file))
          throw new Error('The recording could not be added to this draft.')
      }}
    />
  )
}

// The files among what was pasted into a field.
export const pastedFiles = (e: { clipboardData: DataTransfer }) =>
  Array.from(e.clipboardData.items)
    .filter(i => i.kind === 'file')
    .map(i => i.getAsFile())
    .filter((f): f is File => f !== null)
