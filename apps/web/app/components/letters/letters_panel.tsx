'use client'

import { useCallback, useEffect, useId, useMemo, useState } from 'react'
import {
  Archive,
  ArrowLeft,
  Ellipsis,
  Inbox,
  LogOut,
  Pin,
  PinOff,
  RefreshCw,
  SquarePen,
  Trash2,
  Volume2,
  VolumeX,
  X,
} from 'lucide-react'
import { Button, Chip, IconButton, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, More, useAction, usePages, useSource } from '../loaded'
import { FieldError } from '../ui'
import { LetterComposer } from './letter_composer'
import { LetterList, rowFromSummary } from './letter_list'
import { LetterView } from './letter_view'
import { hostedReply, type ReplyMode } from '../../lib/letters/compose'
import { draftKey, loadDraft, type StorageLike } from '../../lib/letters/drafts'
import {
  LETTER_PAGE_SIZE,
  threadView,
  type LettersService,
  type RemoteLetterThread,
} from '../../lib/letters/remote'
import type { LetterNode } from '../../lib/letters/types'

interface LettersPanelProps {
  service: LettersService
  account: string
  home: string
  storage: StorageLike
  onClose?: () => void
}

const FOLDERS = {
  inbox: { label: 'Inbox', empty: 'No letters yet. Choose New letter to start a conversation.' },
  sent: { label: 'Sent', empty: 'Letters you send will appear here.' },
  requests: { label: 'Requests', empty: 'No requests to review.' },
  archive: { label: 'Archive', empty: 'Your archived letters will appear here.' },
  trash: { label: 'Trash', empty: 'Trash is empty.' },
} as const
type Folder = keyof typeof FOLDERS
type Compose = 'new' | { node: LetterNode; mode: ReplyMode }

const MOVES = {
  accept: 'Request accepted and moved to Inbox.',
  ignore: 'Request ignored.',
  archive: 'Letter archived.',
  trash: 'Letter moved to Trash.',
  restore: 'Letter moved to Inbox.',
  leave: 'You left this letter. Rejoin it in Archive.',
  rejoin: 'You rejoined this letter.',
} as const

function Reader({
  service,
  cid,
  folder,
  back,
  reply,
  read,
  changed,
}: {
  service: LettersService
  cid: string
  folder: Folder
  back: () => void
  reply: (node: LetterNode, mode: ReplyMode) => void
  read: (cid: string) => void
  changed: (message?: string) => void
}) {
  const [load, source] = useSource(signal => service.get(cid, signal), [service, cid])
  const [more, setMore] = useState(false)
  const { busy, error, run } = useAction()
  const id = useId()
  const move = (action: keyof typeof MOVES) =>
    void run(async () => {
      const fn = service[action]
      if (!fn) throw new Error('This action needs a newer server.')
      await fn(cid)
      changed(MOVES[action])
      back()
    })
  const toggle = (name: 'pin' | 'mute', value: boolean) =>
    void run(async () => {
      const fn = service[name]
      if (!fn) throw new Error('This action needs a newer server.')
      await fn(cid, value)
      source.change(thread => ({ ...thread, [name === 'pin' ? 'pinned' : 'muted']: value }))
      changed()
    })
  return (
    <Stack
      gap="sm"
      place="min-h-0 flex-1"
      onKeyDown={e => {
        if (e.key !== 'Escape' || e.nativeEvent.isComposing || e.defaultPrevented) return
        e.preventDefault()
        e.stopPropagation()
        if (more) setMore(false)
        else if (!busy) back()
      }}
    >
      <Row gap="xs" justify="between">
        <Button icon={ArrowLeft} disabled={busy} onClick={back}>
          Back to {FOLDERS[folder].label}
        </Button>
        {load.status === 'ready' && (
          <Loaded load={load} what="this letter" skeleton={null} hold={false}>
            {thread =>
              thread.folder !== 'requests' &&
              thread.folder !== 'trash' && (
                <Row gap="none">
                  <IconButton
                    icon={thread.pinned ? PinOff : Pin}
                    label={thread.pinned ? 'Unpin' : 'Pin'}
                    disabled={busy}
                    onClick={() => toggle('pin', !thread.pinned)}
                  />
                  <IconButton
                    icon={thread.muted ? Volume2 : VolumeX}
                    label={thread.muted ? 'Unmute' : 'Mute'}
                    disabled={busy}
                    onClick={() => toggle('mute', !thread.muted)}
                  />
                  <IconButton
                    icon={Ellipsis}
                    label="More letter actions"
                    aria-expanded={more}
                    aria-controls={more ? id : undefined}
                    onClick={() => setMore(!more)}
                  />
                </Row>
              )
            }
          </Loaded>
        )}
      </Row>
      <FieldError message={error} />
      <Stack gap="sm" place="min-h-0 flex-1 overflow-y-auto">
        <Loaded load={load} what="this letter">
          {thread => (
            <>
              {thread.folder === 'requests' ? (
                <Surface tone="secondary" pad="md" gap="xs">
                  <p className="text-sm">Accept this request to move it to your inbox and reply.</p>
                  <Row gap="xs" wrap>
                    <Button variant="filled" disabled={busy} onClick={() => move('accept')}>
                      Accept
                    </Button>
                    <Button variant="danger" disabled={busy} onClick={() => move('ignore')}>
                      Ignore
                    </Button>
                  </Row>
                </Surface>
              ) : thread.folder === 'trash' || thread.left ? (
                <Surface tone="secondary" pad="md" gap="xs">
                  <p className="text-sm">
                    {thread.left
                      ? 'You left this letter and won’t receive replies.'
                      : 'This letter is in Trash.'}
                  </p>
                  <Button
                    icon={Inbox}
                    place="self-start"
                    variant="tonal"
                    disabled={busy}
                    onClick={() => move(thread.left ? 'rejoin' : 'restore')}
                  >
                    {thread.left ? 'Rejoin' : 'Move to inbox'}
                  </Button>
                </Surface>
              ) : null}
              {more && (
                <Surface id={id} pad="xs" radius="lg">
                  {thread.folder === 'archive' ? (
                    !thread.left && (
                      <Button
                        align="start"
                        icon={Inbox}
                        disabled={busy}
                        onClick={() => move(thread.left === undefined ? 'rejoin' : 'restore')}
                      >
                        Move to inbox
                      </Button>
                    )
                  ) : (
                    <Button
                      align="start"
                      icon={Archive}
                      disabled={busy}
                      onClick={() => move('archive')}
                    >
                      Archive
                    </Button>
                  )}
                  {!thread.left && (
                    <Button
                      align="start"
                      icon={LogOut}
                      disabled={busy}
                      onClick={() => move('leave')}
                    >
                      Leave letter
                    </Button>
                  )}
                  <Button
                    align="start"
                    variant="danger"
                    icon={Trash2}
                    disabled={busy}
                    onClick={() => move('trash')}
                  >
                    Move to trash
                  </Button>
                </Surface>
              )}
              <Thread
                thread={thread}
                service={service}
                read={read}
                reply={busy ? undefined : reply}
              />
            </>
          )}
        </Loaded>
      </Stack>
    </Stack>
  )
}

function Thread({
  thread,
  service,
  read,
  reply,
}: {
  thread: RemoteLetterThread
  service: LettersService
  read: (cid: string) => void
  reply?: (node: LetterNode, mode: ReplyMode) => void
}) {
  const conversation = useMemo(() => threadView(thread), [thread])
  const { error, run } = useAction()
  const { cid, unread } = thread
  const markRead = useCallback(() => {
    if (!unread || !service.markRead) return
    void run(async () => {
      await service.markRead?.(cid)
      read(cid)
    })
  }, [cid, unread, read, run, service])
  useEffect(markRead, [markRead])
  return (
    <>
      {error && (
        <Row gap="xs" wrap>
          <span role="alert" className="text-sm text-error">
            Couldn’t mark this letter as read.
          </span>
          <Button onClick={markRead}>Try again</Button>
        </Row>
      )}
      <LetterView
        conversation={conversation}
        onReply={
          reply && thread.folder !== 'trash' && thread.folder !== 'requests'
            ? (id, mode) => {
                const node = conversation.nodes.find(item => item.id === id)
                if (node) reply(node, mode)
              }
            : undefined
        }
      />
    </>
  )
}

export function LettersPanel({ service, account, home, storage, onClose }: LettersPanelProps) {
  const [folder, setFolder] = useState<Folder>('inbox')
  const [query, setQuery] = useState('')
  const [selected, setSelected] = useState<string | null>(null)
  const [compose, setCompose] = useState<Compose | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const key = draftKey(home, account, 'new')
  const [hasDraft, setHasDraft] = useState(() => !!loadDraft(storage, key))
  const [list, source] = usePages(
    async (cursor, signal) => {
      const offset = Number(cursor)
      const items = await service.list(folder, offset, signal)
      return { items, next: items.length < LETTER_PAGE_SIZE ? null : String(offset + items.length) }
    },
    letter => letter.cid,
    [service, folder]
  )
  const read = useCallback(
    (cid: string) => {
      source.change(rows => rows.map(row => (row.cid === cid ? { ...row, unread: false } : row)))
    },
    [source]
  )
  const changed = (message?: string) => {
    setNotice(message ?? null)
    source.refresh()
  }

  if (compose) {
    const reply = compose === 'new' ? null : compose
    return (
      <LetterComposer
        account={account}
        home={home}
        draftId={reply ? (reply.mode === 'all' ? 'all:' : '') + reply.node.id : 'new'}
        storage={storage}
        initial={
          reply && selected
            ? hostedReply(home, account, selected, reply.node, reply.mode)
            : undefined
        }
        mode={reply?.mode}
        parent={reply?.node}
        onSend={async draft => {
          const sent =
            reply && selected ? await service.reply(selected, draft) : await service.create(draft)
          setSelected(null)
          changed(
            sent.remote?.length
              ? 'Queued for delivery to other instances.'
              : reply
                ? 'Reply sent.'
                : 'Letter sent.'
          )
        }}
        onClose={() => {
          setHasDraft(!!loadDraft(storage, key))
          setCompose(null)
        }}
      />
    )
  }

  if (selected)
    return (
      <Surface tone="plain" radius="none" pad="sm" place="min-h-0 flex-1">
        <Reader
          key={selected}
          service={service}
          cid={selected}
          folder={folder}
          back={() => setSelected(null)}
          reply={(node, mode) => setCompose({ node, mode })}
          read={read}
          changed={changed}
        />
      </Surface>
    )

  const needle = query.trim().toLowerCase()
  return (
    <Stack gap="none" place="min-h-0 min-w-0 flex-1">
      <Surface
        as="header"
        tone="plain"
        radius="none"
        pad="md"
        inset="bar"
        gap="xs"
        border="bottom"
        place="shrink-0"
      >
        <Row gap="xs">
          <TextField
            type="search"
            label="Search loaded letters"
            labelShown={false}
            placeholder="Search letters"
            value={query}
            onChange={e => setQuery(e.target.value)}
          />
          <IconButton icon={RefreshCw} label="Refresh letters" onClick={() => changed()} />
          <Button
            icon={SquarePen}
            variant="filled"
            place="shrink-0"
            onClick={() => {
              setNotice(null)
              setCompose('new')
            }}
          >
            {hasDraft ? 'Resume draft' : 'New letter'}
          </Button>
          {onClose && <IconButton icon={X} label="Close letters" onClick={onClose} />}
        </Row>
        <Row gap="2xs" role="group" aria-label="Letter folders" wrap>
          {(Object.keys(FOLDERS) as Folder[]).map(item => (
            <Chip
              key={item}
              variant="reaction"
              place="grow"
              on={folder === item}
              onClick={() => {
                setQuery('')
                setNotice(null)
                setFolder(item)
              }}
            >
              <span className="text-xs">{FOLDERS[item].label}</span>
            </Chip>
          ))}
        </Row>
      </Surface>
      <Surface tone="plain" radius="none" pad="sm" gap="xs" place="min-h-0 flex-1 overflow-y-auto">
        {notice && (
          <p role="status" className="text-sm text-primary">
            {notice}
          </p>
        )}
        <Loaded
          load={list}
          what="letters"
          empty={<LetterList rows={[]} onOpen={setSelected} empty={FOLDERS[folder].empty} />}
        >
          {pages => {
            const rows = pages.items.filter(
              row =>
                !needle ||
                [row.subject, row.author, row.snippet].some(text =>
                  text?.toLowerCase().includes(needle)
                )
            )
            return (
              <>
                <LetterList
                  rows={rows.map(rowFromSummary)}
                  onOpen={cid => {
                    setNotice(null)
                    setSelected(cid)
                  }}
                  empty="No matches in the loaded letters."
                />
                <More pages={pages} label="Load older letters" />
              </>
            )
          }}
        </Loaded>
      </Surface>
    </Stack>
  )
}
