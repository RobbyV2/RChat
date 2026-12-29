'use client'

import { useEffect, useState, useSyncExternalStore } from 'react'
import { HardDrive } from 'lucide-react'
import { useAccount, useStore } from '../lib/client/react'
import { client } from '../lib/client/client'
import { storedCredential } from '../lib/client/credentials'
import { storedOwner } from '../lib/offline/owner'
import { displayed, type Download } from '../lib/offline/download'
import { openDownloads, type DownloadStore } from '../lib/platform/web_downloads'
import { replaceSpoilers } from '../lib/spoilers'
import { Button, ListRow, TextField } from './controls'
import { Row, Stack, Surface } from './layout'
import { OfflineLetters } from './letters/offline'
import { DownloadedForum } from './forum/downloaded'
import { useNameLabels } from './name'
import { copyName, downloadSummary, hasContent } from './offline_copy'
import { DownloadedMessages } from './offline_reader'
import { DownloadedServers } from './server_browser/downloaded'
import { DownloadedRoomEvents } from './room/downloaded_room_events'
import { FieldError } from './ui'

type Hit = { id: number; row: Download; author: string; content: string; at: number; post?: number }

export function OfflineColdStart() {
  const account = useAccount()
  const blocked = useStore(s => s.guest || s.streamer || s.signedOut || s.authExpired)
  const book = useSyncExternalStore(
    client.book.subscribe,
    client.book.getState,
    client.book.getState
  )
  const username =
    !blocked && storedCredential(account.conn, book, account.credentialTarget)?.username
  if (!username) return <OfflineFailure message="No saved account is available for offline use." />
  return <OfflineLibrary key={username} username={username} />
}

function OfflineLibrary({ username }: { username: string }) {
  const account = useAccount()
  const say = useNameLabels()
  const [library, setLibrary] = useState<{ store: DownloadStore; rows: Download[] } | null>(null)
  const [selected, setSelected] = useState<{ row: Download; post?: number } | null>(null)
  const [messages, setMessages] = useState<Hit[] | null>(null)
  const [query, setQuery] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [retry, setRetry] = useState(0)
  const search = query.trim()
  useEffect(() => {
    const controller = new AbortController()
    const signal = AbortSignal.any([controller.signal, account.lifetime.sessionMark()])
    const owner = storedOwner(account.conn, username, signal)
    if (!owner) {
      setError('This account has no offline storage on this device.')
      return
    }
    void (async () => {
      const store = await openDownloads(owner)
      const copies = await store.list()
      if (!signal.aborted)
        setLibrary({
          store,
          rows: copies.filter(copy => !copy.denied && hasContent(displayed(copy))),
        })
    })().catch(() => {
      if (!signal.aborted) setError('Offline storage could not be opened.')
    })
    return () => controller.abort()
  }, [account, username, retry])

  useEffect(() => {
    if (!library || selected || !search) return
    const request = new AbortController()
    const { signal } = request
    setMessages(null)
    setError(null)
    void (async () => {
      const all: Hit[] = []
      for (const row of library.rows) {
        const schedule = displayed(row).schedule
        if (schedule) {
          for (const event of schedule.events) {
            const content = [event.title, event.description].filter(Boolean).join('\n')
            if (content.toLowerCase().includes(search.toLowerCase()))
              all.push({ id: event.id, row, author: 'Room event', content, at: event.starts_at })
            if (all.length >= 500) break
          }
        } else {
          for await (const page of library.store.scan(row, { text: search, signal })) {
            for (const message of page) {
              all.push({
                id: message.id,
                row,
                author: message.author.display_name || message.author.username,
                content: message.offlineForum?.post?.title || message.content,
                at: message.created_at,
                post: message.thread_root_id ?? message.offlineForum?.post?.id,
              })
              if (all.length >= 500) break
            }
            if (all.length >= 500) break
          }
        }
        if (all.length >= 500) break
      }
      if (!signal.aborted) setMessages(all.reverse())
    })().catch(() => {
      if (!signal.aborted) setError('Offline messages could not be read.')
    })
    return () => request.abort()
  }, [library, selected, search])

  if (error && !library)
    return (
      <OfflineFailure
        message={error}
        retry={() => {
          setError(null)
          setRetry(x => x + 1)
        }}
      />
    )

  const row = selected?.row
  const copy = row && displayed(row)
  return (
    <Surface
      tone="plain"
      gap="md"
      place="h-app overflow-auto"
      pad="md"
      safe="all"
      look="wrap-anywhere"
    >
      <Row gap="sm">
        <HardDrive aria-hidden className="shrink-0" />
        <h1 className="min-w-0 text-lg font-medium text-on-surface">Offline copies</h1>
      </Row>
      <p role="status" className="text-sm text-on-surface-variant">
        The instance is unavailable. Copies on this device may be out of date.
      </p>
      {library && row && copy ? (
        <Stack gap="md">
          <Row gap="sm" wrap>
            <Button onClick={() => setSelected(null)}>All copies</Button>
            <h2 className="text-lg font-medium text-on-surface">{copyName(say, row)}</h2>
          </Row>
          {copy.schedule ? (
            <DownloadedRoomEvents copy={copy} />
          ) : copy.forum ? (
            <DownloadedForum
              reader={library.store}
              copy={row}
              key={row.revision}
              initialPost={selected.post}
            />
          ) : (
            <DownloadedMessages download={row} source={library.store} initialQuery={search} />
          )}
        </Stack>
      ) : (
        <>
          <OfflineLetters cold={username} />
          {!library ? (
            <p role="status">Checking downloads…</p>
          ) : !library.rows.length ? (
            <p role="status">No conversations are available offline.</p>
          ) : (
            <>
              <TextField
                label="Search all downloaded conversations"
                value={query}
                onChange={event => setQuery(event.target.value)}
                placeholder="Search local messages and events"
              />
              {search ? (
                error ? (
                  <FieldError message={error} />
                ) : !messages ? (
                  <p role="status">Searching this device…</p>
                ) : !messages.length ? (
                  <p role="status">No matching downloaded messages or events.</p>
                ) : (
                  messages.map(message => (
                    <ListRow
                      key={`${message.row.scope}:${message.id}`}
                      label={say.covered(
                        replaceSpoilers(message.content, () => '[spoiler]'),
                        'Saved message'
                      )}
                      description={
                        <>
                          {copyName(say, message.row)} · {say.covered(message.author, 'Author')} ·{' '}
                          {new Date(message.at * 1000).toLocaleString()}
                        </>
                      }
                      onClick={() => setSelected(message)}
                      chevron
                      wrap
                    />
                  ))
                )
              ) : (
                <>
                  <DownloadedServers rows={library.rows} open={row => setSelected({ row })} />
                  {library.rows.map(download => (
                    <ListRow
                      key={download.scope}
                      icon={HardDrive}
                      label={copyName(say, download)}
                      description={
                        <span className="whitespace-pre-line tabular-nums">
                          {downloadSummary(download, null)}
                        </span>
                      }
                      onClick={() => setSelected({ row: download })}
                      chevron
                      wrap
                    />
                  ))}
                </>
              )}
            </>
          )}
        </>
      )}
    </Surface>
  )
}

function OfflineFailure({ message, retry }: { message: string; retry?: () => void }) {
  return (
    <Surface
      tone="plain"
      gap="md"
      place="h-app overflow-auto"
      justify="center"
      align="center"
      pad="md"
      safe="all"
      look="wrap-anywhere"
    >
      <HardDrive aria-hidden />
      <p role="alert" className="text-center text-on-surface-variant">
        {message}
      </p>
      {retry && <Button onClick={retry}>Try again</Button>}
    </Surface>
  )
}
