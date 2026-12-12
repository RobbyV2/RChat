'use client'

import { useId, useRef, useState } from 'react'
import { ArrowDown, ArrowUp, Ellipsis, Pin } from 'lucide-react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { useStore } from '../../lib/client/react'
import {
  changeProblem,
  cleanLabel,
  FORUM_LIMIT,
  PEER_VOTE_PRIVACY,
  type PostChange,
  type Vote,
} from '../../lib/forum/rules'
import { roomSwitches } from '../../lib/place/features'
import type { ForumAction } from '../../lib/p2p/server/forums'
import type { P2pMessage } from '../../lib/p2p/dm'
import { errorText } from '../../lib/slices/ctx'
import { useMask } from '../../lib/store'
import { replaceSpoilers } from '../../lib/spoilers'
import { Button, IconButton, ListRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Dialog, FieldError, fieldCls } from '../ui'
import type { Forum } from './compose'
import { Tags } from './fields'

export const plain = (s: string) => replaceSpoilers(s, () => '[spoiler]', true)

type Item = { forum: Forum; message: P2pMessage }

function useAction({ forum, message }: Item) {
  const app = useP2pApp()!
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const lock = useRef(false)
  const run = async (action: ForumAction, done?: () => void) => {
    if (lock.current) return
    lock.current = true
    setBusy(true)
    setError(null)
    try {
      const id = await app.p2pServer.forumAction(forum.room, forum.ch, message.id, action)
      if (!id) throw new Error('The post is unavailable.')
      done?.()
    } catch (e) {
      setError(errorText(e))
    } finally {
      lock.current = false
      setBusy(false)
    }
  }
  return { run, error, busy }
}

export function VoteControl({ forum, message }: Item) {
  const { run, busy, error } = useAction({ forum, message })
  const [changed, say] = useState('')
  const options = forum.options
  const votes = message.forum?.votes
  if (!votes || options.votes === 'off') return null
  const can = message.sender !== forum.actor.id && forum.actor.send
  const choose = (value: Vote) => {
    const next = votes.mine === value ? 0 : value
    const score = votes.ups - votes.downs + next - votes.mine
    void run({ kind: 'vote', value: next }, () => say('Score ' + score))
  }
  return (
    <Row gap="xs" wrap>
      {can && (
        <IconButton
          icon={ArrowUp}
          label="Upvote"
          pressed={votes.mine === 1}
          disabled={busy}
          onClick={() => choose(1)}
        />
      )}
      <span className="text-sm tabular-nums" aria-label="Score">
        {votes.ups - votes.downs}
      </span>
      <span className="sr-only" role="status">
        {changed}
      </span>
      {can && options.votes === 'updown' && (
        <IconButton
          icon={ArrowDown}
          label="Downvote"
          pressed={votes.mine === -1}
          disabled={busy}
          onClick={() => choose(-1)}
        />
      )}
      <FieldError message={error} />
    </Row>
  )
}

export function PostActions({ forum, message, onClose }: Item & { onClose(): void }) {
  const { actor, options } = forum
  const post = message.forum?.post
  const { run, busy, error } = useAction({ forum, message })
  const [edit, setEdit] = useState<'title' | 'tags' | 'body' | 'slow' | null>(null)
  const [text, setText] = useState('')
  const [tags, setTags] = useState<readonly string[]>([])
  const [confirm, ask] = useState<{ label: string; change: PostChange } | null>(null)
  const server = useP2p(s => s.servers[forum.room])
  const settings = useStore(s => s.settings)
  const canEdit = roomSwitches(server, settings, forum.ch).part('edits') !== null
  const mask = useMask()
  if (!post) return null
  const s = post.state
  const op = actor.id === s.author
  const can = actor.send && (actor.moderator || op)
  const close = () => {
    if (busy) return
    if (edit) setEdit(null)
    else if (confirm) ask(null)
    else onClose()
  }
  const change = (value: PostChange) => void run({ kind: 'change', change: value }, onClose)
  if (confirm)
    return (
      <Dialog top title={confirm.label + '?'} onClose={close}>
        <Stack gap="md">
          <p className="break-words">{mask(plain(s.title))}</p>
          <FieldError message={error} />
          <Row gap="sm" justify="end" wrap>
            <Button autoFocus disabled={busy} onClick={close}>
              Cancel
            </Button>
            <Button variant="filled" busy={busy} onClick={() => change(confirm.change)}>
              {confirm.label}
            </Button>
          </Row>
        </Stack>
      </Dialog>
    )
  if (edit) {
    const submit = () => {
      if (edit === 'body') void run({ kind: 'wiki', body: text }, onClose)
      else if (edit === 'tags') change({ field: 'tags', value: tags })
      else if (edit === 'slow') change({ field: 'slow', value: Number(text) })
      else change({ field: 'title', value: cleanLabel(text) })
    }
    return (
      <Dialog top title={edit === 'slow' ? 'Reply slow mode' : 'Edit ' + edit} onClose={close}>
        <Stack
          as="form"
          gap="lg"
          onSubmit={e => {
            e.preventDefault()
            submit()
          }}
        >
          {edit === 'tags' ? (
            <Tags
              options={options.tags}
              values={tags}
              onChange={setTags}
              restricted={!actor.moderator}
              limit={FORUM_LIMIT.attached}
            />
          ) : edit === 'body' ? (
            <Stack as="label" gap="xs">
              Opening post
              <textarea
                className={fieldCls}
                autoFocus
                required
                rows={8}
                maxLength={8000}
                value={text}
                disabled={busy}
                onChange={e => setText(e.target.value)}
              />
            </Stack>
          ) : (
            <Stack as="label" gap="xs">
              {edit === 'slow' ? 'Seconds between replies' : 'Title'}
              <input
                className={fieldCls}
                autoFocus
                required
                value={text}
                disabled={busy}
                type={edit === 'slow' ? 'number' : 'text'}
                min={0}
                max={FORUM_LIMIT.slow}
                maxLength={2 * FORUM_LIMIT.title}
                onChange={e => setText(e.target.value)}
              />
            </Stack>
          )}
          <FieldError message={error} />
          <Row gap="sm" justify="end">
            <Button disabled={busy} onClick={close}>
              Cancel
            </Button>
            <Button type="submit" variant="filled" busy={busy}>
              Save
            </Button>
          </Row>
        </Stack>
      </Dialog>
    )
  }
  const item = (label: string, action: PostChange) => {
    if (changeProblem(s, action, actor, { options, has: post.has, replyInPost: () => false }))
      return null
    return <ListRow label={label} disabled={busy} onClick={() => ask({ label, change: action })} />
  }
  return (
    <Dialog top title="Post options" onClose={close}>
      <Stack gap="xs">
        <p className="font-medium break-words">{mask(plain(s.title))}</p>
        <VoteControl forum={forum} message={message} />
        {can && (!s.locked || actor.moderator) && (
          <>
            <ListRow
              label="Edit title"
              onClick={() => {
                setText(s.title)
                setEdit('title')
              }}
            />
            {!!options.tags.length && (
              <ListRow
                label="Edit tags"
                onClick={() => {
                  setTags(s.tags)
                  setEdit('tags')
                }}
              />
            )}
          </>
        )}
        {canEdit &&
          actor.send &&
          s.wiki &&
          !post.has.poll &&
          (op || actor.moderator || !s.locked) && (
            <ListRow
              label="Edit wiki"
              onClick={() => {
                setText(message.body)
                setEdit('body')
              }}
            />
          )}
        {can && (
          <>
            {item(s.closed ? 'Reopen' : 'Close post', { field: 'closed', value: !s.closed })}
            {item(s.archived ? 'Unarchive' : 'Archive', { field: 'archived', value: !s.archived })}
            {!post.has.poll &&
              item(s.wiki ? 'Stop wiki edits' : 'Let members edit this post', {
                field: 'wiki',
                value: !s.wiki,
              })}
            {item(s.locked ? 'Unlock' : 'Lock post', { field: 'locked', value: !s.locked })}
            {item(s.pin === null ? 'Pin to forum' : 'Unpin', {
              field: 'pin',
              value: s.pin === null ? 0 : null,
            })}
            {item(s.faq === null ? 'Add to FAQ' : 'Remove from FAQ', {
              field: 'faq',
              value: s.faq === null ? 0 : null,
            })}
            {s.answer && item('Clear answer', { field: 'answer', value: null })}
            {actor.moderator && (
              <ListRow
                label="Reply slow mode"
                onClick={() => {
                  setText(String(s.slow))
                  setEdit('slow')
                }}
              />
            )}
          </>
        )}
        <FieldError message={error} />
        <Row gap="sm" justify="end">
          <Button onClick={close}>Done</Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

export function PostMore({ forum, message }: Item) {
  const [open, show] = useState(false)
  return (
    <>
      <IconButton
        icon={Ellipsis}
        label="Post options"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => show(true)}
      />
      {open && <PostActions forum={forum} message={message} onClose={() => show(false)} />}
    </>
  )
}

function Answer({ forum, message, reply }: Item & { reply: string }) {
  const { run, busy, error } = useAction({ forum, message })
  const s = message.forum?.post?.state
  const label = useId()
  if (!s || s.ptype !== 'question') return null
  if (s.answer === reply)
    return <span className="text-sm font-medium text-primary">Accepted answer</span>
  if (s.answer || !forum.actor.send || !(forum.actor.moderator || s.author === forum.actor.id))
    return null
  return (
    <>
      <Button
        busy={busy}
        aria-describedby={error ? label : undefined}
        onClick={() => void run({ kind: 'change', change: { field: 'answer', value: reply } })}
      >
        Accept answer
      </Button>
      <FieldError message={error} id={label} />
    </>
  )
}

export function ThreadActions({ message, root, forum }: Item & { root: P2pMessage }) {
  const mask = useMask()
  if (!root.forum?.post || !message.forum) return null
  const head = root.id === message.id
  const { state, editor } = root.forum.post
  return (
    <Surface tone="plain" pad="sm" inset="bar" gap="xs">
      {head && forum.options.votes !== 'off' && (
        <p className="text-xs text-on-surface-variant">{PEER_VOTE_PRIVACY}</p>
      )}
      {head && (
        <Row wrap gap="xs">
          {state.pin !== null && <Pin size={14} aria-label="Pinned" />}
          <h3 className="font-medium break-words">{mask(plain(state.title))}</h3>
          {state.locked && <span className="text-xs">Locked</span>}
          {state.closed && <span className="text-xs">Closed</span>}
          {editor && <span className="text-xs">Wiki edit</span>}
        </Row>
      )}
      <Row gap="xs" wrap>
        <VoteControl forum={forum} message={message} />
        {head ? (
          <PostMore forum={forum} message={message} />
        ) : (
          <Answer forum={forum} message={root} reply={message.id} />
        )}
      </Row>
    </Surface>
  )
}
