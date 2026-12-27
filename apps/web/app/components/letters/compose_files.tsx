'use client'

import { useRef } from 'react'
import { FileText, Paperclip, X } from 'lucide-react'
import { fmtSize } from '../../lib/bytes'
import { notAName } from '../../lib/names'
import { checkFileBudget } from '../../lib/letters/seal_files'
import { Button, IconButton } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'

export function attachmentLimit(files: File[], sealed: boolean, included: { size: bigint }[] = []) {
  if (sealed) {
    try {
      checkFileBudget([...files, ...included])
    } catch {
      return 'Include up to 10 files totaling 1 MiB after encryption and padding.'
    }
  } else if (
    files.length > 10 ||
    files.reduce((sum, file) => sum + file.size, 0) > 25 * 1024 * 1024
  ) {
    return 'Attach up to 10 files totaling 25 MiB.'
  }
  return null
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
          <Row gap="xs" wrap place="min-w-0 flex-1">
            <span className="min-w-0 text-sm wrap-anywhere">
              <Masked text={file.name} />
            </span>
            <span className="text-xs text-on-surface-variant">{fmtSize(file.size)}</span>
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
