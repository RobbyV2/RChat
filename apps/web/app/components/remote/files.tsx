'use client'

import { Download, X } from 'lucide-react'
import type { MediaRef } from '../../lib/api/gen'
import { sendTo } from '../../lib/asks'
import { fmtSize } from '../../lib/bytes'
import { useAccount, useStore } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import { downloadFile, sharedFileNotice, type RemoteFile } from '../../lib/remote/files'
import { downloadName, PREVIEW_MAX } from '../../lib/sniff'
import { audioCandidate } from '../../lib/voice_note/playback'
import { errorText } from '../../lib/store'
import { Button, IconButton } from '../controls'
import { Row } from '../layout'
import { useAction } from '../loaded'
import { FieldError, Note } from '../ui'
import { AudioAttachment } from '../voice_note/player'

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
  const previews = useStore(s => s.settings.asset_previews)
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
  if (!media.spoiler && previews && audioCandidate(name, media.mime, media.size))
    return (
      <AudioAttachment
        key={JSON.stringify([host, message, media.id])}
        name={name}
        size={media.size}
        busy={busy}
        save={download}
        expires={media.expires_at}
        load={signal => sendTo(account, downloadFile(host, message, signal, PREVIEW_MAX))}
        footer={<FieldError message={error} />}
      />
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

export function RemotePendingFile({
  selected,
  remove,
  disabled,
}: {
  selected: RemoteFile
  remove: () => void
  disabled: boolean
}) {
  return (
    <Row gap="xs" wrap>
      <Note>
        {downloadName(selected.file.name)} ({fmtSize(selected.file.size)})
      </Note>
      <IconButton icon={X} label="Remove attachment" disabled={disabled} onClick={remove} />
    </Row>
  )
}
