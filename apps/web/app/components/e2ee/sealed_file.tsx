'use client'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { Message } from '../../lib/api/gen'
import { mediaBlobOf } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { unb64u } from '../../lib/e2ee/bytes'
import { FILE_KEY, openFile, type FileKey } from '../../lib/e2ee/file_seal'
import { fileKind } from '../../lib/file_card'
import { sharing } from '../../lib/platform'
import { FileCard } from '../file_card'

type Load = { kind: 'idle' | 'loading' | 'failed' } | { kind: 'open'; blob: Blob }

// Object URLs this component made, revoked when it lets go of them.
function useObjectUrl(blob: Blob | null) {
  const [url, setUrl] = useState<string | null>(null)
  useEffect(() => {
    if (!blob) return setUrl(null)
    const made = URL.createObjectURL(blob)
    setUrl(made)
    return () => URL.revokeObjectURL(made)
  }, [blob])
  return url
}

const shownImage = (k: FileKey) => k.mime.startsWith('image/') && !!k.w && !!k.h

// The file of an encrypted DM message: fetched sealed, opened on this device, shown or saved.
export function SealedFile({ m, file }: { m: Message; file: unknown }) {
  const acct = useAccount()
  const own = useStore(s => s.me?.username === m.author.username)
  const key = useMemo(() => {
    const read = FILE_KEY.parse(file)
    return read.ok ? read.value : null
  }, [file])
  const media = m.e2ee?.media ?? null
  const [load, setLoad] = useState<Load>({ kind: 'idle' })
  const busy = useRef(false)
  const thumb = useMemo(() => {
    const bytes = key?.thumb ? unb64u(key.thumb) : null
    return bytes ? new Blob([new Uint8Array(bytes)], { type: 'image/jpeg' }) : null
  }, [key])
  const thumbUrl = useObjectUrl(thumb)
  const open = useCallback(async (): Promise<Blob | null> => {
    if (load.kind === 'open') return load.blob
    if (!key || !media || media.removed || busy.current) return null
    busy.current = true
    setLoad({ kind: 'loading' })
    const blob = await mediaBlobOf(acct, media.id)
      .then(sealed => openFile(sealed, key))
      .catch(() => null)
    busy.current = false
    setLoad(blob ? { kind: 'open', blob } : { kind: 'failed' })
    return blob
  }, [acct, key, media, load])
  const fullUrl = useObjectUrl(load.kind === 'open' ? load.blob : null)
  const image = !!key && shownImage(key)
  useEffect(() => {
    if (image && load.kind === 'idle') void open()
  }, [image, load.kind, open])
  if (!key || !media)
    return (
      <p data-e2ee-file="bad" className="text-sm italic text-on-surface-variant">
        This file couldn&apos;t be opened
      </p>
    )
  if (media.removed)
    return (
      <p data-e2ee-file="removed" className="text-sm italic text-on-surface-variant">
        This file was removed
      </p>
    )
  const save = () =>
    void open().then(blob => {
      if (blob) sharing().saveBlob(key.name, blob)
    })
  const src = fullUrl ?? thumbUrl
  return (
    <FileCard
      name={key.name}
      own={own}
      fileMask
      kind={fileKind(key.name, key.mime)}
      size={key.size}
      progress={null}
      primary={{ label: 'Download', onClick: save, disabled: load.kind === 'loading' }}
      menu={{ download: load.kind === 'loading' ? null : save, link: null }}
      data={{ 'data-e2ee-file': load.kind }}
      preview={
        image && src ? (
          <img
            src={src}
            alt=""
            data-e2ee-image={fullUrl ? 'full' : 'thumb'}
            width={key.w}
            height={key.h}
            className="block max-h-80 w-auto max-w-full rounded-lg object-contain"
          />
        ) : undefined
      }
      footer={
        load.kind === 'failed' ? (
          <p className="text-xs text-error">This file couldn&apos;t be decrypted</p>
        ) : undefined
      }
    />
  )
}
