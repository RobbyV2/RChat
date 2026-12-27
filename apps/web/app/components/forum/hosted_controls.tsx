'use client'

import { useState, useEffect } from 'react'
import { ArrowUp, ArrowDown } from 'lucide-react'
import { ask, ops, sendTo } from '../../lib/asks'
import type {
  ForumConfig,
  ForumPostEdit,
  ForumStatePatch,
  ForumTag,
  ForumVotes,
  PostSummary,
} from '../../lib/api/gen'
import { useAccount, useStore } from '../../lib/client/react'
import { postChanged } from '../../lib/forum/hosted'
import { FORUM_LIMIT } from '../../lib/forum/rules'
import { followsThread } from '../../lib/notify'
import { Button, IconButton } from '../controls'
import { Row, Stack } from '../layout'
import { fieldCls, FieldError } from '../ui'
import { Pick, Tags } from './fields'

export function hostedTags(tags: ForumTag[]) {
  return tags.map(t => ({
    id: String(t.id),
    name: t.name,
    emoji: t.emoji ?? undefined,
    color: t.color && /^#[a-f0-9]{6}$/i.test(t.color) ? parseInt(t.color.slice(1), 16) : undefined,
    mod: t.moderated ? (true as const) : undefined,
    pos: t.position,
  }))
}

export type Tally = { id: number; ups: number; downs: number; mine?: number | null }
export function HostedVote({
  tally,
  mode,
  canVote,
  own,
  onChange,
}: {
  tally: Tally
  mode?: ForumVotes
  canVote?: boolean
  own: boolean
  onChange?(t: Tally): void
}) {
  const account = useAccount()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const signedIn = useStore(s => !!s.me && !s.guest)
  if (!mode || mode === 'off') return null
  const can = signedIn && canVote && !own && tally.mine != null
  const vote = async (value: number) => {
    if (!can || busy) return
    const mark = account.lifetime.sessionMark()
    setBusy(true)
    setError(null)
    try {
      const path = { id: tally.id }
      const change =
        value === tally.mine
          ? ask.call(ops.forum_clear_vote, { path })
          : ask.call(ops.forum_vote, { path, body: { value } })
      const next = await sendTo(account, change)
      if (mark === account.lifetime.sessionMark()) onChange?.(next)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'Could not update your vote.')
    } finally {
      setBusy(false)
    }
  }
  return (
    <Row gap="xs" wrap>
      {can && (
        <IconButton
          icon={ArrowUp}
          label="Upvote"
          pressed={tally.mine === 1}
          disabled={busy}
          onClick={() => void vote(1)}
        />
      )}
      <span className="text-sm tabular-nums" aria-live="polite">
        Score {tally.ups - (mode === 'updown' ? tally.downs : 0)}
      </span>
      {can && mode === 'updown' && (
        <IconButton
          icon={ArrowDown}
          label="Downvote"
          pressed={tally.mine === -1}
          disabled={busy}
          onClick={() => void vote(-1)}
        />
      )}
      <FieldError message={error} />
    </Row>
  )
}

export function HostedFollow({
  scope,
  post,
  onChange,
}: {
  scope: string
  post: PostSummary
  onChange?(post: PostSummary): void
}) {
  const account = useAccount()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const update = async (level: string) => {
    if (busy) return
    const mark = account.lifetime.sessionMark()
    setBusy(true)
    setError(null)
    try {
      const path = { id: post.id }
      if (level) await sendTo(account, ask.call(ops.forum_follow, { path, body: { level } }))
      else await sendTo(account, ask.call(ops.forum_unfollow, { path }))
      if (mark !== account.lifetime.sessionMark()) return
      const view = account.store.getState().view
      if (view?.kind === 'channel' && view.channelId === post.channel_id)
        account.inbox.follows.changed(view.server, post.id, level || null)
      const next = { ...post, following: level || null }
      onChange?.(next)
      postChanged(account, next)
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : 'Could not change notifications.')
    } finally {
      setBusy(false)
    }
  }
  useEffect(() => {
    const state = account.store.getState()
    const desired = post.following === 'all'
    if (state.me && followsThread(state.notifyPrefs, scope, false) !== desired)
      state.setThreadFollow(scope, desired, false)
  }, [post.following, scope, account])
  return (
    <Row gap="xs" wrap>
      <select
        className={fieldCls}
        aria-label="Follow post"
        disabled={busy}
        value={post.following ?? ''}
        onChange={e => void update(e.currentTarget.value)}
      >
        <option value="">Follow post</option>
        <option value="all">All replies</option>
        <option value="mentions">Mentions only</option>
      </select>
      <FieldError message={error} />
    </Row>
  )
}

export type Update = ForumStatePatch | { edit: ForumPostEdit } | number | null
export function HostedPostEditor({
  post,
  config,
  moderator,
  busy,
  change,
}: {
  post: PostSummary
  config: ForumConfig
  moderator: boolean
  busy: boolean
  change(update: Update): void
}) {
  const [title, setTitle] = useState(post.title)
  const [tags, setTags] = useState(post.tags.map(String))
  const [kind, setKind] = useState(post.type)
  const [slow, setSlow] = useState(post.slowmode_seconds ?? 0)
  const [faq, setFaq] = useState(post.faq_question ?? '')
  const [position, setPosition] = useState((post.faq ?? 0) + 1)
  const [pin, setPin] = useState((post.pinned ?? 0) + 1)
  const types = Array.from(
    new Set([
      post.type,
      ...(config.types ?? []).filter(t => moderator || t.type !== 'announcement').map(t => t.type),
    ])
  )
  const different = tags.join(',') !== post.tags.join(',')
  const trimmed = title.trim()
  const patch: ForumPostEdit = {
    ...(trimmed !== post.title ? { title: trimmed } : {}),
    ...(different ? { tags: tags.map(Number) } : {}),
    ...(kind !== post.type ? { type: kind } : {}),
    ...(moderator && slow !== (post.slowmode_seconds ?? 0) ? { slowmode_seconds: slow } : {}),
  }
  return (
    <details>
      <summary className="cursor-pointer text-sm font-medium">Edit post</summary>
      <Stack as="fieldset" gap="sm" disabled={busy}>
        <label>
          Title
          <input
            className={fieldCls}
            maxLength={FORUM_LIMIT.title}
            value={title}
            onChange={e => setTitle(e.target.value)}
          />
        </label>
        {types.length > 1 && (
          <Pick label="Post type" value={kind} choices={types} onChange={setKind} />
        )}
        {kind !== 'question' && post.solved && (
          <p>Changing the type will clear the accepted answer.</p>
        )}
        <Tags
          options={hostedTags(config.tags ?? [])}
          values={tags}
          restricted={!moderator}
          onChange={setTags}
          limit={FORUM_LIMIT.attached}
        />
        {moderator && (
          <label>
            Reply slow mode in seconds
            <input
              className={fieldCls}
              type="number"
              min={0}
              max={FORUM_LIMIT.slow}
              value={slow}
              onChange={e => setSlow(Number(e.currentTarget.value))}
            />
          </label>
        )}
        <Button
          disabled={
            !trimmed ||
            !Object.keys(patch).length ||
            !!(different && config.require_tag && !tags.length)
          }
          onClick={() => change({ edit: patch })}
        >
          Save post
        </Button>
        {moderator && (
          <>
            <label>
              FAQ question
              <input
                className={fieldCls}
                maxLength={FORUM_LIMIT.title}
                placeholder={post.title}
                value={faq}
                onChange={e => setFaq(e.currentTarget.value)}
              />
            </label>
            <Row gap="xs" wrap>
              <label>
                FAQ position
                <input
                  className={fieldCls}
                  type="number"
                  min={1}
                  max={FORUM_LIMIT.faq}
                  value={position}
                  onChange={e => setPosition(Number(e.currentTarget.value))}
                />
              </label>
              <Button
                disabled={position < 1 || position > FORUM_LIMIT.faq}
                onClick={() =>
                  change({ faq: { position: position - 1, question: faq.trim() || null } })
                }
              >
                Save FAQ entry
              </Button>
            </Row>
            <Row gap="xs" wrap>
              <label>
                Pin position
                <input
                  className={fieldCls}
                  type="number"
                  min={1}
                  max={FORUM_LIMIT.pins}
                  value={pin}
                  onChange={e => setPin(Number(e.currentTarget.value))}
                />
              </label>
              <Button
                disabled={pin < 1 || pin > FORUM_LIMIT.pins}
                onClick={() => change({ pin_position: pin - 1 })}
              >
                Save pin
              </Button>
            </Row>
          </>
        )}
      </Stack>
    </details>
  )
}
