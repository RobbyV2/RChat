'use client'

import { useRef } from 'react'
import { Download, Paperclip, X } from 'lucide-react'
import type { MediaRef } from '../../lib/api/gen'
import { sendTo } from '../../lib/asks'
import { fmtSize } from '../../lib/bytes'
import { useAccount } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import { downloadFile, sharedFileNotice, type RemoteFile } from '../../lib/remote/files'
import { downloadName } from '../../lib/sniff'
import { errorText } from '../../lib/store'
import { Button, IconButton } from '../controls'
import { Row } from '../layout'
import { useAction } from '../loaded'
import { FieldError, Note } from '../ui'

export function RemoteAttachment({
  host,
  message,
  media,
}: {
  host: string
  message: number
  media: MediaRef
}) {
  const account = useAccount()
  const { run, busy, error } = useAction()
  if (media.removed || media.kind !== 'server')
    return <Note>{sharedFileNotice(media) ?? 'Attachment unavailable'}</Note>
  const name = downloadName(media.filename)
  const download = () =>
    void run(
      async () => {
        const signal = account.lifetime.sessionMark()
        const blob = await sendTo(account, downloadFile(host, message, signal))
        if (signal.aborted) return
        if (!sharing(account, () => !signal.aborted).saveBlob(name, blob))
          throw new Error('Could not save the attachment.')
      },
      { guard: account.lifetime.inSession, text: errorText }
    )
  return (
    <Row gap="xs" wrap>
      <Button icon={Download} disabled={busy} onClick={download}>
        {media.spoiler ? 'Download spoiler attachment' : name}
      </Button>
      {media.size !== null && <Note>{fmtSize(media.size)}</Note>}
      <FieldError message={error} />
    </Row>
  )
}

export function RemotePicker({
  selected,
  set,
  disabled,
}: {
  selected: RemoteFile | null
  set: (value: RemoteFile | null) => void
  disabled: boolean
}) {
  const input = useRef<HTMLInputElement>(null)
  if (selected)
    return (
      <Row gap="xs" wrap>
        <Note>
          {downloadName(selected.file.name)} ({fmtSize(selected.file.size)})
        </Note>
        <IconButton
          icon={X}
          label="Remove attachment"
          disabled={disabled}
          onClick={() => set(null)}
        />
      </Row>
    )
  return (
    <>
      <IconButton
        icon={Paperclip}
        label="Attach a file"
        disabled={disabled}
        onClick={() => input.current?.click()}
      />
      <input
        ref={input}
        type="file"
        data-file-input
        className="hidden"
        disabled={disabled}
        onChange={event => {
          const file = event.target.files?.[0]
          if (file) set({ file })
          event.target.value = ''
        }}
      />
    </>
  )
}
