'use client'

import { useEffect, useMemo, useState } from 'react'
import { HardDrive } from 'lucide-react'
import { useAccount } from '../lib/client/react'
import { client } from '../lib/client/client'
import { storedCredential } from '../lib/client/credentials'
import { storedOwner } from '../lib/offline/owner'
import { displayed, type Download } from '../lib/offline/download'
import { openDownloads, type DownloadStore } from '../lib/platform/web_downloads'
import { fmtSize } from '../lib/bytes'
import { Button, ListRow, TextField } from './controls'
import { Row, Surface } from './layout'
import { OfflineLetters } from './letters/offline'
import { DownloadedForum } from './forum/downloaded'
import { DownloadedServers } from './server_browser/downloaded'
import { DownloadedRoomEvents, savedCount } from './room/downloaded_room_events'

export function OfflineColdStart() {
  const account = useAccount()
  const [store, setStore] = useState<DownloadStore | null>(null)
  const [rows, setRows] = useState<Download[]>([])
  const [selected, setSelected] = useState<Download | null>(null)
  const [post, setPost] = useState<number>()
  const [messages, setMessages] = useState<
    {
      id: number
      scope: string
      label: string
      author: string
      content: string
      at: number
      post?: number
    }[]
  >([])
  const [query, setQuery] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [retry, setRetry] = useState(0)
  const username = useMemo(
    () =>
      storedCredential(account.conn, client.book.getState(), account.credentialTarget)?.username ??
      null,
    [account, retry]
  )

  useEffect(() => {
    if (!username) return
    const controller = new AbortController()
    const owner = storedOwner(account.conn, username, controller.signal)
    if (!owner) return
    let live = true
    void openDownloads(owner).then(
      async next => {
        if (!live) return next.close()
        setStore(next)
        const copies = await next.list()
        if (live) setRows(copies.filter(copy => !copy.denied))
      },
      e => live && setError(e instanceof Error ? e.message : 'Offline storage could not be opened.')
    )
    return () => {
      live = false
      controller.abort()
    }
  }, [account, username, retry])

  useEffect(() => {
    if (
      !store ||
      (selected && (displayed(selected).forum || displayed(selected).schedule)) ||
      (!selected && !query.trim())
    ) {
      setMessages([])
      return
    }
    let live = true
    void (async () => {
      const all: {
        id: number
        scope: string
        label: string
        author: string
        content: string
        at: number
        post?: number
      }[] = []
      const targets = selected ? [selected] : rows
      for (const target of targets) {
        const schedule = displayed(target).schedule
        if (schedule) {
          for (const event of schedule.events) {
            const content = [event.title, event.description].filter(Boolean).join('\n')
            if (content.toLowerCase().includes(query.toLowerCase()))
              all.push({
                id: event.id,
                scope: target.scope,
                label: target.label,
                author: 'Room event',
                content,
                at: event.starts_at,
              })
            if (all.length >= 500) break
          }
          if (all.length >= 500) break
          continue
        }
        for await (const page of store.scan(target, { text: query })) {
          for (const message of page)
            all.push({
              id: message.id,
              scope: target.scope,
              label: target.label,
              author: message.author.display_name || message.author.username,
              content: message.offlineForum?.post?.title || message.content,
              at: message.created_at,
              post: message.thread_root_id ?? message.offlineForum?.post?.id,
            })
          if (all.length >= 500) break
        }
        if (all.length >= 500) break
      }
      if (live) setMessages(all.reverse())
    })().catch(
      e => live && setError(e instanceof Error ? e.message : 'Offline messages could not be read.')
    )
    return () => {
      live = false
    }
  }, [store, selected, query, rows])

  if (!username) return <OfflineFailure message="No saved account is available for offline use." />
  if (error && !store)
    return (
      <OfflineFailure
        message={error}
        retry={() => {
          setError(null)
          setRetry(x => x + 1)
        }}
      />
    )

  return (
    <Surface tone="plain" gap="md" place="h-app overflow-auto" pad="xl">
      <Surface tone="plain" gap="md" pad="xl">
        <Row gap="sm" align="center">
          <HardDrive aria-hidden />
          <h1 className="text-lg font-medium text-on-surface">Offline copies</h1>
        </Row>
        <p role="status" className="text-sm text-on-surface-variant">
          The instance is unavailable. These copies are stored on this device and may be stale.
          Reconnect before trusting access or sending anything.
        </p>
        {error && <p className="text-sm text-error">{error}</p>}
        <OfflineLetters cold={username} />
        <TextField
          label="Search all downloaded conversations"
          value={query}
          onChange={event => {
            setSelected(null)
            setQuery(event.target.value)
          }}
          placeholder="Search local messages and events"
        />
        {query && !selected && (
          <p role="status" className="text-xs text-on-surface-variant">
            Searching downloaded messages and events on this device only.
          </p>
        )}
        {query && !selected && !messages.length && (
          <p role="status" className="text-sm text-on-surface-variant">
            No matching downloaded messages or events.
          </p>
        )}
        {!rows.length && (
          <p className="text-sm text-on-surface-variant">No manual conversations are downloaded.</p>
        )}
        {!query && !selected && (
          <DownloadedServers
            rows={rows}
            open={row => {
              setPost(undefined)
              setSelected(row)
            }}
          />
        )}
        {!query &&
          rows.map(download => {
            const copy = download.saved ?? download.pending
            if (!copy) return null
            return (
              <ListRow
                key={download.scope}
                icon={HardDrive}
                label={download.label}
                description={`${savedCount(copy)} · ${fmtSize(copy.bytes)} · ${download.pending ? 'partial' : 'complete'}`}
                onClick={() => {
                  setPost(undefined)
                  setSelected(download)
                }}
                chevron
              />
            )
          })}
        {!selected &&
          query &&
          messages.map(message => (
            <article
              key={`${message.scope}:${message.id}`}
              className="border-b border-outline-variant"
              onClick={() => {
                const next = rows.find(row => row.scope === message.scope)
                if (next) {
                  setPost(message.post)
                  setSelected(next)
                }
              }}
            >
              <Surface tone="plain" gap="xs" pad="sm">
                <p className="text-xs text-on-surface-variant">
                  {message.label} · {message.author} ·{' '}
                  {new Date(message.at * 1000).toLocaleString()}
                </p>
                <p dir="auto" className="whitespace-pre-wrap break-words text-sm text-on-surface">
                  {message.content}
                </p>
              </Surface>
            </article>
          ))}
      </Surface>
      {selected && (
        <Surface tone="plain" gap="md" pad="xl">
          <Row gap="sm" align="center">
            <Button onClick={() => setSelected(null)}>All copies</Button>
            <h2 className="text-lg font-medium text-on-surface">{selected.label}</h2>
          </Row>
          {displayed(selected).schedule ? (
            <DownloadedRoomEvents copy={displayed(selected)} />
          ) : store && displayed(selected).forum ? (
            <DownloadedForum
              reader={store}
              copy={selected}
              key={selected.revision}
              initialPost={post}
            />
          ) : (
            <>
              <TextField
                label="Search this offline conversation"
                value={query}
                onChange={event => setQuery(event.target.value)}
                placeholder="Search saved messages"
              />
              {!messages.length && (
                <p role="status" className="text-sm text-on-surface-variant">
                  No matching messages.
                </p>
              )}
              {messages.map(message => (
                <article key={message.id} className="border-b border-outline-variant">
                  <Surface tone="plain" gap="xs" pad="sm">
                    <p className="text-xs text-on-surface-variant">
                      {message.author} · {new Date(message.at * 1000).toLocaleString()}
                    </p>
                    <p
                      dir="auto"
                      className="whitespace-pre-wrap break-words text-sm text-on-surface"
                    >
                      {message.content}
                    </p>
                  </Surface>
                </article>
              ))}
            </>
          )}
        </Surface>
      )}
    </Surface>
  )
}

function OfflineFailure({ message, retry }: { message: string; retry?: () => void }) {
  return (
    <Surface tone="plain" gap="md" place="h-app" justify="center" align="center" pad="xl">
      <Surface tone="plain" gap="md" pad="xl" align="center">
        <HardDrive aria-hidden />
        <p role="alert" className="text-center text-on-surface-variant">
          {message}
        </p>
        {retry && <Button onClick={retry}>Try again</Button>}
      </Surface>
    </Surface>
  )
}
