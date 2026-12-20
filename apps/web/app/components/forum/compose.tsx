'use client'

import { useEffect, useMemo, useRef, useState } from 'react'
import { useAccount, useClock, useStore } from '../../lib/client/react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { blankDraft, changeType, draftKey, openDraft, type Draft } from '../../lib/forum/drafts'
import { similar, type Card } from '../../lib/forum/query'
import { cleanLabel, composeTypes, FORUM_LIMIT, openingProblem } from '../../lib/forum/rules'
import { needsOf } from '../../lib/p2p/forum_ops'
import { LIMITS } from '../../lib/p2p/content'
import { MATCHES, MATCHES_TITLE, SEND_ANYWAY } from '../../lib/guard_text'
import { readOf, roomGuards } from '../../lib/p2p/rule_guard'
import { PEER_POLL_PRIVACY } from '../../lib/p2p/polls'
import type { ChannelView } from '../../lib/p2p/server/types'
import { draftError, draftRequest, emptyDraft, POLL_QUESTION_MAX } from '../../lib/polls'
import { errorText } from '../../lib/slices/ctx'
import { Button, CheckRow, ListRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Covered } from '../covered'
import { Dialog, FieldError, fieldCls, Masked } from '../ui'
import { Pick, Tags } from './fields'

export type Forum = NonNullable<ChannelView['forum']> & { room: string; ch: string }

function useSavedDraft({ room, ch }: Forum) {
  const account = useAccount()
  const profile = useP2pApp()!
  const identity = useP2p(s => s.ik)
  const username = useStore(s => (!s.guest && !s.streamer ? s.me?.username : undefined))
  const device = useStore(s => s.e2ee.device)
  const instance = useStore(s => s.instance?.id)
  const mark = account.lifetime.sessionMark()
  const origin = account.conn.origin
  return useMemo(() => {
    if (
      !identity ||
      !username ||
      !instance ||
      device?.state !== 'active' ||
      device.shared !== false
    )
      return null
    const key = draftKey(
      account.conn,
      {
        account: JSON.stringify([instance, username]),
        device: device.id,
        kind: 'peer',
        identity,
        room,
      },
      ch
    )
    return openDraft(key, () => {
      const s = account.store.getState()
      const p = profile.useP2p.getState()
      return (
        !mark.aborted &&
        !s.guest &&
        !s.streamer &&
        s.instance?.id === instance &&
        s.me?.username === username &&
        s.e2ee.device?.id === device.id &&
        s.e2ee.device.state === 'active' &&
        s.e2ee.device.shared === false &&
        account.conn.origin === origin &&
        profile.isCurrent() &&
        account.identities.viewed() === profile &&
        p.ik === identity &&
        p.chat?.room === room &&
        p.chat.ch === ch &&
        !!p.servers[room]?.channels.some(c => c.id === ch && c.forum)
      )
    })
  }, [
    account,
    profile,
    mark,
    room,
    ch,
    device?.id,
    device?.state,
    device?.shared,
    identity,
    instance,
    username,
    origin,
  ])
}

export function PostComposer({
  forum,
  cards,
  polls,
  stopped,
  onClose,
  onPosted,
}: {
  forum: Forum
  cards: readonly Card[]
  polls: boolean
  stopped: boolean
  onClose(): void
  onPosted(id: string, warning: string | null): void
}) {
  const { room, ch, options, actor } = forum
  const app = useP2pApp()!
  const saved = useSavedDraft(forum)
  const [opened] = useState(() => saved)
  const types = composeTypes(options, actor, polls)
  const [before, setBefore] = useState(() => {
    const initial = blankDraft(options)
    return (
      opened?.initial ??
      (!types.length || types.includes(initial.ptype)
        ? initial
        : changeType(initial, types[0], options))
    )
  })
  const [draft, setDraft] = useState(before)
  const [confirm, setConfirm] = useState<'close' | 'remove' | 'warn' | null>(null)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const submitting = useRef(false)
  const [title, search] = useState('')
  const clock = useClock()
  useEffect(() => clock.after(400, () => search(draft.title)), [clock, draft.title])
  const matches = useMemo(() => similar(cards, title), [cards, title])
  const patch = (change: Partial<Draft>) => {
    setDraft({ ...draft, ...change })
    setNotice('')
    setError(null)
  }
  const close = () => {
    if (submitting.current) return
    if (confirm) setConfirm(null)
    else if (JSON.stringify(draft) !== JSON.stringify(before)) setConfirm('close')
    else onClose()
  }
  const save = (value: Draft | null) => {
    if (!saved || saved !== opened) return
    setConfirm(null)
    const issue = saved.change(value)
    setError(issue)
    if (!issue) {
      if (value) {
        setBefore(value)
        setNotice('Draft saved on this device.')
      } else onClose()
    }
  }
  const send = async (approved = false) => {
    if (submitting.current || stopped || opened !== saved) return
    const body = draft.body.trim().normalize('NFC')
    const poll =
      draft.ptype === 'poll'
        ? {
            ...emptyDraft(),
            anonymous: false,
            question: body,
            options: draft.choices.split('\n').map(text => ({ text, emoji: null })),
          }
        : undefined
    const post = {
      ptype: draft.ptype,
      title: cleanLabel(draft.title),
      tags: draft.tags,
      ...(draft.ptype === 'announcement' ? { allow_replies: draft.replies } : {}),
    }
    const issue =
      (!types.includes(post.ptype) ? 'Choose an available type.' : null) ??
      openingProblem(post, options, actor, needsOf({ body, poll })) ??
      (poll ? draftError(poll) : null) ??
      (Array.from(body).length > LIMITS.body ? 'Use up to 4,000 characters.' : null)
    if (issue) {
      setError(issue)
      return
    }
    submitting.current = true
    setBusy(true)
    setError(null)
    try {
      const request = poll && draftRequest(poll)
      const host = app.p2pServer.onboardingHost()
      if (host && !approved) {
        const check = await roomGuards(host, room).catch(() => null)
        if (
          check?.({
            ch,
            sender: actor.id,
            body: readOf({ title: post.title, body, poll: request }),
            poll: !!request,
            mentions: [],
            attachments: 0,
            reply: false,
            thread: false,
            guest: false,
            at: Math.floor(clock.now() / 1000),
          })
        ) {
          setConfirm('warn')
          return
        }
      }
      setConfirm(null)
      const id = await app.p2pServer.newPost(room, ch, body, post, request)
      if (!id) throw new Error('Could not post here.')
      onPosted(
        id,
        opened?.broken ? 'The unreadable draft was kept.' : (opened?.change(null) ?? null)
      )
    } catch (e) {
      setError(errorText(e))
    } finally {
      submitting.current = false
      setBusy(false)
    }
  }
  if (opened !== saved)
    return (
      <Dialog top title="Draft closed" onClose={onClose}>
        <p>Your account or device changed.</p>
      </Dialog>
    )
  if (confirm === 'warn')
    return (
      <Dialog top title={MATCHES_TITLE} onClose={close}>
        <Stack gap="lg">
          <p>{MATCHES}</p>
          <Row gap="sm" justify="end">
            <Button autoFocus onClick={close}>
              Cancel
            </Button>
            <Button variant="filled" busy={busy} onClick={() => void send(true)}>
              {SEND_ANYWAY}
            </Button>
          </Row>
        </Stack>
      </Dialog>
    )
  if (confirm)
    return (
      <Dialog
        top
        title={confirm === 'remove' ? 'Delete this draft?' : 'Discard changes?'}
        onClose={close}
      >
        <Stack gap="md">
          <p>
            {confirm === 'remove'
              ? 'The saved copy and your edits will be lost.'
              : 'Your unsaved edits will be lost.'}
          </p>
          <Row justify="end" gap="sm">
            <Button autoFocus onClick={close}>
              Cancel
            </Button>
            <Button
              variant="filled-danger"
              onClick={confirm === 'remove' ? () => save(null) : onClose}
            >
              {confirm === 'remove' ? 'Delete draft' : 'Discard changes'}
            </Button>
          </Row>
        </Stack>
      </Dialog>
    )
  const poll = draft.ptype === 'poll'
  return (
    <Dialog top full title="New post" onClose={close}>
      <Stack
        as="form"
        gap="lg"
        onSubmit={e => {
          e.preventDefault()
          void send()
        }}
      >
        {options.guidelines && (
          <Surface tone="low" pad="md" gap="xs">
            <span className="text-sm font-medium">Posting guidelines</span>
            <p className="text-sm whitespace-pre-wrap break-words">
              <Masked text={options.guidelines} />
            </p>
          </Surface>
        )}
        <Stack as="label" gap="xs">
          Title
          <input
            autoFocus
            value={draft.title}
            disabled={busy}
            className={fieldCls}
            autoComplete="off"
            maxLength={FORUM_LIMIT.title * 2}
            onChange={e => patch({ title: e.target.value })}
          />
        </Stack>
        {matches.length > 0 && (
          <Stack gap="xs">
            <p className="text-sm text-on-surface-variant">Similar posts on this device</p>
            {matches.map(c => (
              <ListRow
                key={c.id}
                label={<Covered what="preview">{c.state.title}</Covered>}
                chevron
                disabled={busy}
                description={c.state.answer ? 'Solved' : undefined}
                onClick={() => void app.p2pThread.open(c.id)}
              />
            ))}
          </Stack>
        )}
        <Pick
          label="Post type"
          value={draft.ptype}
          choices={types.includes(draft.ptype) ? types : [draft.ptype, ...types]}
          onChange={type => {
            if (!busy) patch(changeType(draft, type, options))
          }}
        />
        {(!!options.tags.length || !!draft.tags.length) && (
          <Stack gap="xs">
            <p className="text-sm">{options.require_tag ? 'Tags (required)' : 'Tags'}</p>
            <Tags
              options={options.tags}
              restricted={!actor.moderator}
              limit={FORUM_LIMIT.attached}
              values={draft.tags}
              onChange={tags => {
                if (!busy) patch({ tags })
              }}
            />
          </Stack>
        )}
        <Stack as="label" gap="xs">
          {poll ? 'Question' : 'Post'}
          <textarea
            value={draft.body}
            className={fieldCls}
            rows={poll ? 2 : 7}
            disabled={busy}
            maxLength={2 * (poll ? POLL_QUESTION_MAX : LIMITS.body)}
            onChange={e => patch({ body: e.target.value })}
          />
        </Stack>
        {poll && (
          <Stack as="label" gap="xs">
            Single choice, one option per line
            <textarea
              className={fieldCls}
              rows={4}
              maxLength={4040}
              value={draft.choices}
              disabled={busy}
              onChange={e => patch({ choices: e.target.value })}
            />
            <span className="text-xs text-on-surface-variant">{PEER_POLL_PRIVACY}</span>
          </Stack>
        )}
        {draft.ptype === 'announcement' && (
          <CheckRow
            label="Allow replies"
            checked={draft.replies}
            disabled={busy}
            onChange={replies => patch({ replies })}
          />
        )}
        {saved && (
          <p className="text-xs text-on-surface-variant" role="status">
            {notice ||
              (saved.broken
                ? 'This device has a draft this version cannot read.'
                : 'Saved drafts stay on this device in plain text. Posting clears your saved copy.')}
          </p>
        )}
        <FieldError message={stopped ? 'Posting is currently unavailable.' : error} />
        <Row wrap gap="sm" justify="end">
          {(opened?.initial || opened?.broken || notice) && (
            <Button disabled={busy} onClick={() => setConfirm('remove')}>
              Delete draft
            </Button>
          )}
          {opened && !opened.broken && (
            <Button disabled={busy} onClick={() => save(draft)}>
              Save draft
            </Button>
          )}
          <Button onClick={close} disabled={busy}>
            Cancel
          </Button>
          <Button type="submit" variant="filled" busy={busy} disabled={stopped}>
            Post
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}
