'use client'

import { useEffect, useState } from 'react'
import { useAccount, useStore } from '../lib/client/react'
import { displayed, type Download, type Edition } from '../lib/offline/download'
import type { Downloader } from '../lib/offline/downloader'
import { sharing } from '../lib/platform'
import type { DownloadStore } from '../lib/platform/web_downloads'
import { downloadName } from '../lib/sniff'
import { replaceSpoilers } from '../lib/spoilers'
import type { Message } from '../lib/types'
import { audioCandidate } from '../lib/voice_note/playback'
import { Button, TextField } from './controls'
import { Row, Stack } from './layout'
import { FieldError, Masked, Note } from './ui'
import { AudioAttachment } from './voice_note/player'

const pageSize = 50
type Page = { rows: Message[]; earlier: boolean; audio: Set<number> }

// The index visits pages newest first and each page oldest first. Stop at
// one extra match, including when many pages don't contain the search term.
export async function readPage(
  store: Pick<DownloadStore, 'scan' | 'fileIds'>,
  download: Download,
  text: string,
  before: number | undefined,
  signal: AbortSignal
): Promise<Page> {
  if (download.denied) throw new Error('Access lost')
  const rows: Message[] = []
  const finish = async (earlier: boolean) => {
    const copy = displayed(download)
    const ids = rows.flatMap(({ id, media }) =>
      copy.files &&
      media?.kind === 'server' &&
      !media.removed &&
      !media.spoiler &&
      media.size &&
      media.size <= copy.fileLimit &&
      audioCandidate(media.filename, media.mime, media.size)
        ? [id]
        : []
    )
    const audio = ids.length ? await store.fileIds(download, ids) : new Set<number>()
    signal.throwIfAborted()
    return { rows: rows.reverse(), earlier, audio }
  }
  for await (const page of store.scan(download, { text, before, signal })) {
    for (let i = page.length - 1; i >= 0; i--) {
      if (rows.length === pageSize) return finish(true)
      rows.push(page[i])
    }
  }
  return finish(false)
}

type Reader = { download: Download; source: Downloader | DownloadStore }
const storage = async (source: Reader['source']) => ('file' in source ? source : source.store())

export function DownloadedMessages({
  download,
  source,
  initialQuery = '',
}: Reader & { initialQuery?: string }) {
  const [query, setQuery] = useState(initialQuery)
  const [before, setBefore] = useState<number[]>([])
  const [page, setPage] = useState<Page | null>(null)
  const [failed, setFailed] = useState(false)
  const [retry, setRetry] = useState(0)
  const copy = displayed(download)
  useEffect(() => {
    const request = new AbortController()
    const { signal } = request
    setPage(null)
    setFailed(false)
    void storage(source)
      .then(store => readPage(store, download, query.trim(), before.at(-1), signal))
      .then(
        result => {
          if (!signal.aborted) setPage(result)
        },
        () => {
          if (!signal.aborted) setFailed(true)
        }
      )
    return () => request.abort()
  }, [source, download, query, before, retry])
  if (download.denied) return <FieldError message="Access to this copy was lost." />
  return (
    <Stack gap="sm" look="wrap-anywhere">
      <Note>
        {download.saved
          ? 'Saved messages only. Newer changes may be missing.'
          : 'Partial copy. Resume the download to finish saving messages.'}
      </Note>
      <TextField
        label="Search this offline conversation"
        value={query}
        onChange={e => {
          setQuery(e.currentTarget.value)
          setBefore([])
        }}
      />
      {failed ? (
        <>
          <FieldError message="Could not read this offline copy." />
          <Button onClick={() => setRetry(n => n + 1)}>Try again</Button>
        </>
      ) : !page ? (
        <p role="status">Reading messages…</p>
      ) : (
        !page.rows.length && <p role="status">No matching messages.</p>
      )}
      <Row gap="sm" wrap look="empty:hidden">
        {page?.earlier && (
          <Button onClick={() => setBefore([...before, page.rows[0].id])}>Earlier</Button>
        )}
        {!!before.length && <Button onClick={() => setBefore(before.slice(0, -1))}>Later</Button>}
      </Row>
      {page?.rows.map(message => (
        <Stack key={message.id} as="article" gap="2xs">
          <Row gap="sm" lineGap="3xs" align="baseline" wrap text="xs" ink="muted">
            <span>
              <Masked
                text={message.author.display_name || message.author.username}
                by={message.author.username}
              />
            </span>
            <span className="tabular-nums">
              {new Date(message.created_at * 1000).toLocaleString()}
            </span>
          </Row>
          <p dir="auto" className="text-sm whitespace-pre-wrap empty:hidden">
            <Masked
              text={replaceSpoilers(
                message.content || message.poll?.question || '',
                () => '[spoiler]'
              )}
              by={message.author.username}
            />
          </p>
          {message.media && !message.media.removed && (
            <SavedFile
              key={download.revision}
              download={download}
              source={source}
              message={message}
              copy={copy}
              audio={page.audio.has(message.id)}
            />
          )}
        </Stack>
      ))}
    </Stack>
  )
}

function SavedFile({
  download,
  source,
  message,
  copy,
  audio,
}: Reader & { message: Message; copy: Edition; audio: boolean }) {
  const account = useAccount()
  const previews = useStore(
    s => s.settings.asset_previews && !s.streamer && !s.guest && !s.signedOut && !s.authExpired
  )
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const media = message.media!
  const load = async (signal: AbortSignal) => {
    const data = await (await storage(source)).file(download, message.id)
    const state = account.store.getState()
    if (
      signal.aborted ||
      account.mode !== 'shown' ||
      state.streamer ||
      state.guest ||
      state.signedOut ||
      state.authExpired
    )
      return null
    return data
  }
  const save = async () => {
    const session = account.lifetime.sessionMark()
    setBusy(true)
    setError(null)
    try {
      const data = await load(session)
      if (session.aborted) return
      if (!data) setError('This file was not downloaded.')
      else if (!sharing(account).saveBlob(downloadName(media.filename), data))
        setError('Could not save this file.')
    } catch {
      setError('Could not read the downloaded file.')
    } finally {
      setBusy(false)
    }
  }
  if (audio && previews && account.mode === 'shown')
    return (
      <AudioAttachment
        offline
        name={downloadName(media.filename)}
        size={media.size}
        busy={busy}
        load={load}
        save={() => void save()}
        footer={<FieldError message={error} />}
      />
    )
  return (
    <>
      <Row gap="sm" lineGap="2xs" wrap>
        <span className="min-w-0 text-xs text-on-surface-variant">
          <Masked file text={media.spoiler ? '[spoiler]' : media.filename} />
        </span>
        {copy.files && media.kind === 'server' && media.size && media.size <= copy.fileLimit ? (
          <Button busy={busy} onClick={() => void save()}>
            Save file as…
          </Button>
        ) : (
          <Note>File unavailable offline</Note>
        )}
      </Row>
      <FieldError message={error} />
    </>
  )
}
