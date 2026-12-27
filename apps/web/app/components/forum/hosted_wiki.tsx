'use client'

import { useEffect, useState } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import type { ForumRevision, PostSummary } from '../../lib/api/gen'
import { canOf, hostedMask } from '../../lib/channel_perms'
import { useAccount, useStore } from '../../lib/client/react'
import { postChanged } from '../../lib/forum/hosted'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Dialog, FieldError, Masked, fieldCls } from '../ui'
import type { Update } from './hosted_controls'

type Props = {
  post: PostSummary
  moderator: boolean
  busy: boolean
  change(update: Update): void
  changed?(post: PostSummary): void
}

type Action = 'hide' | 'restore'

// Keep common lines around the changed block. This stays linear even when a
// contributor pastes thousands of single-character lines.
export function WikiDiff({ before, after }: { before: string; after: string }) {
  if (before === after) return <p>Same as the current version.</p>
  const a = before.split('\n')
  const b = after.split('\n')
  let start = 0
  while (start < a.length && a[start] === b[start]) start++
  let endA = a.length
  let endB = b.length
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--
    endB--
  }
  return (
    <div className="break-words whitespace-pre-wrap">
      {start > 0 && (
        <div>
          <Masked text={a.slice(0, start).join('\n')} />
        </div>
      )}
      {endA > start && (
        <del className="block bg-error/10 text-error">
          <span className="sr-only">Removed </span>−{' '}
          <Masked text={a.slice(start, endA).join('\n')} />
        </del>
      )}
      {endB > start && (
        <ins className="block bg-primary/10 text-primary">
          <span className="sr-only">Added </span>+ <Masked text={b.slice(start, endB).join('\n')} />
        </ins>
      )}
      {endA < a.length && (
        <div>
          <Masked text={a.slice(endA).join('\n')} />
        </div>
      )}
    </div>
  )
}

export function WikiHistory({
  rows,
  post,
  content,
  moderator,
  restore,
  busy,
  act,
}: {
  rows: ForumRevision[]
  post: PostSummary
  content: string
  moderator: boolean
  restore: boolean
  busy: boolean
  act(action: Action, rev: number): void
}) {
  const [confirm, setConfirm] = useState<{ action: Action; rev: number } | null>(null)
  return (
    <Stack gap="md">
      <p>Each version is compared with the current post.</p>
      {rows.length === 0 && <p>No earlier versions.</p>}
      {rows.map(row => {
        if (row.hidden && !moderator) return null
        const at = new Date(row.created_at * 1000)
        const prompt = confirm?.rev === row.id && (confirm.action === 'hide' ? moderator : restore)
        return (
          <Surface key={row.id} tone="low" pad="sm" gap="sm">
            <details>
              <summary className="cursor-pointer break-words">
                <Masked text={row.editor ?? 'Deleted user'} /> ·{' '}
                <time dateTime={at.toISOString()}>{at.toLocaleString()}</time>
                {row.hidden && ' · Hidden'}
              </summary>
              {row.title != null && row.title !== post.title && (
                <WikiDiff before={row.title} after={post.title} />
              )}
              <WikiDiff before={row.content} after={content} />
            </details>
            {prompt && confirm ? (
              <Stack gap="xs">
                <p>
                  {confirm.action === 'hide'
                    ? 'Hide this version from everyone except moderators?'
                    : 'Restore this version as a new edit? The current version will remain in history.'}
                </p>
                <Row gap="xs" wrap>
                  <Button
                    disabled={busy}
                    onClick={() => {
                      act(confirm.action, row.id)
                      setConfirm(null)
                    }}
                  >
                    Confirm
                  </Button>
                  <Button disabled={busy} onClick={() => setConfirm(null)}>
                    Cancel
                  </Button>
                </Row>
              </Stack>
            ) : (
              <Row gap="xs" wrap>
                {restore && (
                  <Button
                    disabled={busy}
                    onClick={() => setConfirm({ action: 'restore', rev: row.id })}
                  >
                    Restore
                  </Button>
                )}
                {moderator && !row.hidden && (
                  <Button
                    disabled={busy}
                    onClick={() => setConfirm({ action: 'hide', rev: row.id })}
                  >
                    Hide revision
                  </Button>
                )}
              </Row>
            )}
          </Surface>
        )
      })}
    </Stack>
  )
}

export function HostedWiki(props: Props) {
  const { post, moderator } = props
  const account = useAccount()
  const user = useStore(s => (!s.guest ? s.me?.username : undefined))
  const root = useStore(s =>
    s.panel?.kind === 'thread' && s.panel.root.id === post.id ? s.panel.root : null
  )
  if (!root || post.op_deleted || root.e2ee || root.forward || root.unreadable) return null
  return (
    <Wiki
      key={JSON.stringify([account.renderKey, post.channel_id, post.id, user, moderator])}
      {...props}
      user={user}
      content={root.content}
    />
  )
}

function Wiki({
  post,
  moderator,
  busy,
  change,
  changed,
  user,
  content,
}: Props & {
  user?: string
  content: string
}) {
  const account = useAccount()
  const { id } = post
  const server = useStore(s =>
    s.view?.kind === 'channel' && s.view.channelId === post.channel_id ? s.view.server : null
  )
  const owner = !!user && user === post.author
  const canEdit = useStore(s => {
    const detail = server && s.servers[server]
    if (!detail || !user) return false
    const rights = canOf(hostedMask(detail, post.channel_id, detail.my_perms ?? 0n, true))
    const channel = detail.channels.find(c => c.id === post.channel_id)
    if (!channel || !rights.send || post.locked) return false
    return (
      owner ||
      (!post.closed && channel.member_posts !== false && (rights.threads || post.reply_count > 0))
    )
  })
  const [rows, setRows] = useState<ForumRevision[] | null>(null)
  const [draft, setDraft] = useState<{ previous: string; content: string } | null>(null)
  const [history, setHistory] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [refresh, setRefresh] = useState(0)
  const manage = !!user && (moderator || owner)
  const edit = !!user && post.wiki && (moderator || canEdit)
  const disabled = busy || saving

  useEffect(() => {
    const task = new AbortController()
    const signal = task.signal
    void sendTo(account, ask.call(ops.forum_revisions, { path: { id }, query: {}, signal })).then(
      data => {
        if (!signal.aborted) setRows(data)
      },
      reason => {
        if (!signal.aborted && history)
          setError(reason instanceof Error ? reason.message : 'Could not load revisions.')
      }
    )
    return () => task.abort()
  }, [account, id, history, refresh, post.title, content])

  const submit = async (action: Action | 'edit', rev = 0) => {
    if (disabled || (action === 'edit' && !draft)) return
    const mark = account.lifetime.sessionMark()
    setSaving(true)
    setError(null)
    try {
      const path = { id, rev }
      if (action === 'hide') {
        await sendTo(account, ask.call(ops.forum_revision_hide, { path }))
        if (mark !== account.lifetime.sessionMark()) return
        setRows(
          existing =>
            existing?.map(row => (row.id === rev ? { ...row, hidden: true } : row)) ?? null
        )
      } else {
        const request =
          action === 'edit' && draft
            ? ask.call(ops.forum_wiki_edit, { path: { id }, body: draft })
            : ask.call(ops.forum_revision_restore, { path })
        const updated = await sendTo(account, request)
        if (mark !== account.lifetime.sessionMark()) return
        account.store.getState().applyWsEvent({
          type: 'message_updated',
          server,
          channel_id: post.channel_id,
          message: updated.opening,
        })
        changed?.(updated.post)
        postChanged(account, updated.post)
        setDraft(null)
        setHistory(false)
      }
      setRefresh(value => value + 1)
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : 'Could not update this wiki.')
    } finally {
      setSaving(false)
    }
  }
  const editors = new Set(rows?.flatMap(row => [row.editor, row.current_editor]).filter(Boolean))
  const count = editors.size || 1
  return (
    <>
      <Row gap="xs" wrap>
        {post.wiki && (
          <span className="text-sm">
            Wiki{rows && `, edited by ${count} ${count === 1 ? 'person' : 'people'}`}
          </span>
        )}
        {manage && (
          <Button disabled={disabled} onClick={() => change({ edit: { wiki: !post.wiki } })}>
            {post.wiki ? 'Stop wiki' : 'Make wiki'}
          </Button>
        )}
        {edit && (
          <Button
            disabled={disabled}
            onClick={() => {
              setError(null)
              setDraft({ content, previous: content })
            }}
          >
            Edit wiki
          </Button>
        )}
        {(post.wiki || !!rows?.length) && (
          <Button
            disabled={disabled}
            onClick={() => {
              setError(null)
              setRows(null)
              setHistory(true)
            }}
          >
            Revisions
          </Button>
        )}
      </Row>
      {draft && edit && (
        <Dialog
          title="Edit wiki"
          size="lg"
          onClose={() => {
            if (!saving) setDraft(null)
          }}
        >
          <Stack gap="sm">
            <label>
              Opening text
              <textarea
                className={fieldCls}
                rows={10}
                disabled={disabled}
                value={draft.content}
                onChange={event => setDraft({ ...draft, content: event.currentTarget.value })}
              />
            </label>
            {draft.previous !== content && (
              <p role="alert">
                The post changed while you were editing. Copy your changes and reopen the editor.
              </p>
            )}
            <FieldError message={error} />
            <Row gap="xs" wrap>
              <Button
                variant="filled"
                disabled={disabled || draft.previous !== content || draft.content === content}
                onClick={() => void submit('edit')}
              >
                Save revision
              </Button>
              <Button disabled={saving} onClick={() => setDraft(null)}>
                Cancel
              </Button>
            </Row>
          </Stack>
        </Dialog>
      )}
      {history && (
        <Dialog
          title="Revisions"
          size="lg"
          onClose={() => {
            if (!saving) setHistory(false)
          }}
        >
          <FieldError message={error} />
          {rows ? (
            <WikiHistory
              rows={rows}
              post={post}
              content={content}
              moderator={!!user && moderator}
              restore={manage && (moderator || canEdit)}
              busy={disabled}
              act={(action, rev) => void submit(action, rev)}
            />
          ) : (
            !error && <p role="status">Loading revisions…</p>
          )}
        </Dialog>
      )}
    </>
  )
}
