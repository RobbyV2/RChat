'use client'

import {
  Archive,
  ArchiveX,
  Check,
  Inbox,
  Mail,
  Pin,
  Plus,
  RotateCcw,
  Trash2,
  UserCheck,
  UserX,
  VolumeX,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'
import { Button, IconButton } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { LetterComposer } from './letter_composer'
import { LetterList, type LetterRow } from './letter_list'
import { LetterView } from './letter_view'
import { threadView, type LettersService } from '../../lib/letters/remote'
import type { StorageLike } from '../../lib/letters/drafts'
import type { ConversationView } from '../../lib/letters/types'

interface LettersPanelProps {
  service: LettersService
  account: string
  home: string
  storage: StorageLike
  onClose?: () => void
}

type LetterFolder = 'inbox' | 'requests' | 'archive' | 'trash'
const FOLDERS: readonly { id: LetterFolder; label: string }[] = [
  { id: 'inbox', label: 'Inbox' },
  { id: 'requests', label: 'Requests' },
  { id: 'archive', label: 'Archive' },
  { id: 'trash', label: 'Trash' },
]

export function LettersPanel({ service, account, home, storage, onClose }: LettersPanelProps) {
  const [rows, setRows] = useState<LetterRow[]>([])
  const [selected, setSelected] = useState<ConversationView | null>(null)
  const [compose, setCompose] = useState(false)
  const [replyTo, setReplyTo] = useState<string | null>(null)
  const [busy, setBusy] = useState(true)
  const [actionBusy, setActionBusy] = useState(false)
  const [folder, setFolder] = useState<LetterFolder>('inbox')
  const [threadState, setThreadState] = useState<{
    pinned: boolean
    muted: boolean
    left: boolean
  } | null>(null)
  const [error, setError] = useState<string | null>(null)

  const refresh = useCallback(async () => {
    setBusy(true)
    setError(null)
    try {
      const summaries = await service.list(folder)
      setRows(
        summaries.map(summary => ({
          cid: summary.cid,
          subject: summary.subject,
          snippet: summary.snippet,
          people: [],
          unread: summary.unread,
          lastAt: summary.last_at,
          request: folder === 'requests',
        }))
      )
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'Letters could not be loaded.')
    } finally {
      setBusy(false)
    }
  }, [folder, service])

  useEffect(() => {
    void refresh()
  }, [refresh])

  const open = async (cid: string) => {
    setError(null)
    try {
      const remote = await service.get(cid)
      const view = threadView(remote)
      if (service.markRead && remote.unread > 0) {
        await service.markRead(cid)
        view.nodes = view.nodes.map(node => ({ ...node, read: true }))
      }
      setSelected(view)
      setThreadState({
        pinned: remote.pinned,
        muted: remote.muted,
        left: remote.folder === 'trash',
      })
      setCompose(false)
      setReplyTo(null)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'That letter could not be opened.')
    }
  }

  const action = async (
    name:
      'accept' | 'ignore' | 'archive' | 'trash' | 'restore' | 'pin' | 'mute' | 'leave' | 'rejoin'
  ) => {
    if (!selected) return
    const fn = service[name]
    if (!fn) {
      setError('This action needs a newer server.')
      return
    }
    setActionBusy(true)
    setError(null)
    try {
      await fn(selected.cid)
      if (name === 'pin' || name === 'mute') {
        setThreadState(current =>
          current ? { ...current, [name === 'pin' ? 'pinned' : 'muted']: true } : current
        )
      } else {
        setSelected(null)
        setThreadState(null)
      }
      await refresh()
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'The letter action failed.')
    } finally {
      setActionBusy(false)
    }
  }

  const initial = useMemo(() => {
    if (!replyTo || !selected) return undefined
    const node = selected.nodes.find(item => item.id === replyTo)
    if (!node) return undefined
    return {
      to: [node.author],
      cc: node.cc,
      bcc: [],
      subject: node.subject,
      body: '',
      parent: node.id,
      cid: selected.cid,
    }
  }, [replyTo, selected])

  const send = async (draft: Parameters<LettersService['create']>[0]) => {
    if (selected && replyTo) await service.reply(selected.cid, draft)
    else await service.create(draft)
    setCompose(false)
    setReplyTo(null)
    await refresh()
  }

  return (
    <Stack gap="none" place="h-full min-h-0 w-full">
      <Surface as="header" tone="plain" radius="none" pad="md" inset="bar" place="shrink-0">
        <Row gap="xs">
          <Mail size={18} aria-hidden className="text-on-surface-variant" />
          <span className="font-medium">Letters</span>
          <Row gap="none" place="ml-auto shrink-0">
            <Button
              icon={Plus}
              onClick={() => {
                setSelected(null)
                setReplyTo(null)
                setCompose(true)
              }}
            >
              New letter
            </Button>
            {onClose && <IconButton icon={X} label="Close letters" onClick={onClose} />}
          </Row>
        </Row>
        <Row gap="2xs" role="tablist" aria-label="Letter folders" wrap>
          {FOLDERS.map(item => (
            <Button
              key={item.id}
              size="sm"
              variant={folder === item.id ? 'tonal' : 'text'}
              aria-pressed={folder === item.id}
              onClick={() => {
                setFolder(item.id)
                setSelected(null)
                setThreadState(null)
              }}
            >
              {item.label}
            </Button>
          ))}
        </Row>
      </Surface>
      {error && (
        <Surface tone="plain" radius="none" pad="md" inset="bar">
          <span role="alert" className="text-sm text-error">
            {error}
          </span>
        </Surface>
      )}
      <Surface tone="plain" radius="none" pad="sm" place="min-h-0 flex-1 overflow-y-auto">
        {compose ? (
          <LetterComposer
            account={account}
            home={home}
            draftId={replyTo ?? 'new'}
            storage={storage}
            initial={initial}
            onSend={send}
            onClose={() => {
              setCompose(false)
              setReplyTo(null)
            }}
          />
        ) : selected ? (
          <Stack gap="sm">
            <Row gap="xs" wrap>
              <Button icon={Inbox} onClick={() => setSelected(null)}>
                Back to letters
              </Button>
              {folder === 'requests' ? (
                <>
                  <Button
                    variant="accept"
                    icon={UserCheck}
                    busy={actionBusy}
                    onClick={() => void action('accept')}
                  >
                    Accept
                  </Button>
                  <Button
                    variant="danger"
                    icon={UserX}
                    busy={actionBusy}
                    onClick={() => void action('ignore')}
                  >
                    Ignore
                  </Button>
                </>
              ) : (
                <>
                  {folder === 'trash' ? (
                    <Button
                      icon={RotateCcw}
                      busy={actionBusy}
                      onClick={() => void action('restore')}
                    >
                      Restore
                    </Button>
                  ) : (
                    <>
                      <Button
                        icon={Archive}
                        busy={actionBusy}
                        onClick={() => void action('archive')}
                      >
                        Archive
                      </Button>
                      <Button
                        icon={Trash2}
                        variant="danger"
                        busy={actionBusy}
                        onClick={() => void action('trash')}
                      >
                        Trash
                      </Button>
                    </>
                  )}
                  {!threadState?.pinned && (
                    <Button icon={Pin} busy={actionBusy} onClick={() => void action('pin')}>
                      Pin
                    </Button>
                  )}
                  {!threadState?.muted && (
                    <Button icon={VolumeX} busy={actionBusy} onClick={() => void action('mute')}>
                      Mute
                    </Button>
                  )}
                  {!threadState?.left && (
                    <Button icon={ArchiveX} busy={actionBusy} onClick={() => void action('leave')}>
                      Leave
                    </Button>
                  )}
                  {threadState?.left && (
                    <Button icon={Check} busy={actionBusy} onClick={() => void action('rejoin')}>
                      Rejoin
                    </Button>
                  )}
                </>
              )}
            </Row>
            <LetterView
              conversation={selected}
              onReply={id => {
                setReplyTo(id)
                setCompose(true)
              }}
            />
          </Stack>
        ) : busy ? (
          <Surface tone="plain" pad="xl" align="center">
            <span role="status">Loading letters…</span>
          </Surface>
        ) : (
          <LetterList rows={rows} onOpen={cid => void open(cid)} />
        )}
      </Surface>
    </Stack>
  )
}
