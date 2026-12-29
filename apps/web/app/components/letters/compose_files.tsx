'use client'

import { useRef } from 'react'
import { FileText, Paperclip, X } from 'lucide-react'
import { fmtSize } from '../../lib/bytes'
import { useStore } from '../../lib/client/react'
import { limitsOf } from '../../lib/instance_limits'
import { checkAttachments, MAX_BYTES, nextFileLimit } from '../../lib/letters/attachments'
import { checkFileBudget, nextSealedFileLimit } from '../../lib/letters/seal_files'
import { notAName } from '../../lib/names'
import { letterBlock, uploadLimit } from '../../lib/policy'
import { Button, IconButton } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'
import { VoiceRecorder } from '../voice_note/recorder'

export function attachmentLimit(files: File[], sealed: boolean, included: { size: bigint }[] = []) {
  try {
    if (sealed) checkFileBudget([...files, ...included])
    else checkAttachments(files)
  } catch {
    return sealed
      ? 'Include up to 10 files totaling 1 MiB after encryption and padding.'
      : 'Attach up to 10 files totaling 25 MiB.'
  }
  return null
}

export function LetterRecorder({
  mode,
  files,
  included = [],
  disabled,
  add,
}: {
  mode: 'hosted' | 'peer' | 'sealed'
  files: File[]
  included?: { size: bigint }[]
  disabled: boolean
  add: (files: File[]) => void
}) {
  // Only plain account delivery uses the media uploader. Sealed letters
  // carry padded files, and a peer-only letter stays on the peer connection.
  const limit = useStore(s => {
    if (mode === 'peer') return MAX_BYTES
    if (letterBlock(s, false, true)) return 0
    if (mode === 'sealed') return MAX_BYTES
    return s.settings.asset_uploads ? uploadLimit(s, limitsOf(s.instance).upload_bytes) : 0
  })
  if (!limit) return null
  const remaining =
    mode === 'sealed' ? nextSealedFileLimit([...files, ...included]) : nextFileLimit(files)
  return (
    <VoiceRecorder
      disabled={disabled}
      maxBytes={Math.min(limit, remaining)}
      onRecorded={file => add([file])}
    />
  )
}

export function AttachFiles({
  sealed,
  disabled,
  add,
}: {
  sealed: boolean
  disabled: boolean
  add: (files: File[]) => void
}) {
  const input = useRef<HTMLInputElement>(null)
  return (
    <>
      <input
        type="file"
        multiple
        hidden
        aria-label="Choose attachments"
        ref={input}
        disabled={disabled}
        onChange={event => {
          const files = Array.from(event.currentTarget.files ?? [])
          event.currentTarget.value = ''
          add(files)
        }}
      />
      <Button
        icon={Paperclip}
        disabled={disabled}
        title={sealed ? 'Up to 10 files, 1 MiB after padding' : 'Up to 10 files, 25 MiB total'}
        onClick={() => input.current?.click()}
      >
        Attach files
      </Button>
    </>
  )
}

export function AttachedFiles({
  files,
  remove,
}: {
  files: File[]
  remove: (index: number) => void
}) {
  if (!files.length) return null
  return (
    <Stack as="ul" aria-label="Attachments" gap="2xs" place="min-w-0">
      {files.map((file, index) => (
        <Surface as="li" key={index} row pad="sm" inset="bar" gap="sm" tone="low" radius="lg">
          <FileText aria-hidden size={18} className="shrink-0 text-on-surface-variant" />
          <Row gap="xs" lineGap="3xs" align="baseline" wrap place="flex-1">
            <span className="min-w-0 text-sm wrap-anywhere">
              <Masked text={file.name} />
            </span>
            <span className="ml-auto text-xs tabular-nums text-on-surface-variant">
              {fmtSize(file.size)}
            </span>
          </Row>
          <IconButton
            icon={X}
            label={notAName(`Remove attachment ${index + 1}`)}
            onClick={() => remove(index)}
          />
        </Surface>
      ))}
    </Stack>
  )
}
