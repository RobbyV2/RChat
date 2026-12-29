'use client'

import { useEffect, useState } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import type { ForumConfig, ForumVotes, PostSummary } from '../../lib/api/gen'
import { useAccount, useStore } from '../../lib/client/react'
import { postChanged } from '../../lib/forum/hosted'
import { threadKey } from '../../lib/view'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import ThreadPanel from '../thread_panel'
import {
  HostedFollow,
  HostedVote,
  HostedPostEditor,
  type Tally,
  type Update,
} from './hosted_controls'
import { Masked } from '../ui'
import { HostedMove } from './hosted_move'
import { HostedWiki } from './hosted_wiki'

// Keep the usual message rows, history, blocking and replies for every thread.
export default function HostedThreadPanel() {
  const root = useStore(s => (s.panel?.kind === 'thread' ? s.panel.root : null))
  const channelId = root?.channel_id
  const forum = useStore(s => {
    if (s.view?.kind !== 'channel' || s.view.channelId !== channelId) return false
    return s.servers[s.view.server]?.channels.some(c => c.id === channelId && c.kind === 'forum')
  })
  return forum && root && channelId ? (
    <QuestionThread key={root.id} id={root.id} channelId={channelId} />
  ) : (
    <ThreadPanel />
  )
}

type Current = {
  post: PostSummary
  moderator: boolean | undefined
  mode?: ForumVotes
  canVote?: boolean
  config?: ForumConfig
  tallies?: Map<number, Tally>
}

function QuestionThread({ id, channelId }: { id: number; channelId: number }) {
  const account = useAccount()
  const roles = useStore(s =>
    s.view?.kind === 'channel' ? s.servers[s.view.server]?.my_role_ids?.join(',') : undefined
  )
  const rights = useStore(s =>
    s.view?.kind === 'channel' ? s.servers[s.view.server]?.my_perms : undefined
  )
  const replies = useStore(s => s.messages[threadKey(id)])
  const [current, setCurrent] = useState<Current | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  useEffect(() => {
    if (busy) return
    const task = new AbortController()
    const signal = task.signal
    void sendTo(
      account,
      ask.call(ops.forum_posts_list, {
        path: { id: channelId },
        query: { post_id: id, status: 'all' },
        signal,
      })
    ).then(
      async page => {
        if (signal.aborted) return
        const post = [...page.pinned, ...page.posts].find(p => p.id === id)
        if (!post) return setCurrent(null)
        const mode = page.votes
        const details: Current = { post, moderator: page.moderator, mode, canVote: page.can_vote }
        if (mode !== undefined && account.store.getState().me && !account.store.getState().guest) {
          const edit =
            page.moderator ||
            (post.author === account.store.getState().me?.username && !post.locked)
          if (edit)
            details.config = await sendTo(
              account,
              ask.call(ops.forum_get, { path: { id: channelId }, signal })
            ).catch(() => undefined)
          if (mode !== 'off' && replies?.length) {
            const ids = replies.map(m => m.id).filter(n => n > 0)
            details.tallies = new Map()
            for (let i = 0; i < ids.length && !signal.aborted; i += 100) {
              const data = await sendTo(
                account,
                ask.call(ops.forum_engagement, {
                  path: { id },
                  query: { replies: ids.slice(i, i + 100).join(',') },
                  signal,
                })
              ).catch(() => [])
              for (const row of data) details.tallies.set(row.id, row)
            }
          }
        }
        if (!signal.aborted) setCurrent(details)
      },
      () => {
        if (!signal.aborted) setCurrent(null)
      }
    )
    return () => task.abort()
  }, [account, channelId, id, busy, replies, roles, rights])

  const change = async (update: Update) => {
    if (busy || !current) return
    setBusy(true)
    setError('')
    try {
      const path = { id }
      const request =
        update === null
          ? ask.call(ops.forum_clear_answer, { path })
          : typeof update === 'number'
            ? ask.call(ops.forum_answer, { path, body: { message_id: update } })
            : 'edit' in update
              ? ask.call(ops.forum_post_edit, { path, body: update.edit })
              : ask.call(ops.forum_post_state, { path, body: update })
      const changed = await sendTo(account, request)
      setCurrent({ ...current, post: changed })
      postChanged(account, changed)
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : 'The post could not be updated.')
    } finally {
      setBusy(false)
    }
  }
  return (
    <HostedPostPanel
      current={current}
      busy={busy}
      error={error}
      change={change}
      changed={post => setCurrent(c => c && { ...c, post })}
      vote={tally => {
        if (!current) return
        if (tally.id === id) {
          const post = { ...current.post, ...tally, score: tally.ups - tally.downs }
          setCurrent(c => c && { ...c, post })
          postChanged(account, post)
        } else setCurrent(c => c && { ...c, tallies: new Map(c.tallies).set(tally.id, tally) })
      }}
    />
  )
}

export function HostedPostPanel({
  current,
  busy,
  error,
  change,
  changed,
  vote,
}: {
  changed?(post: PostSummary): void
  vote?(tally: Tally): void
  current: Current | null
  busy: boolean
  error: string
  change(update: Update): void
}) {
  const account = useAccount()
  const username = useStore(s => (!s.guest ? s.me?.username : undefined))
  const replies = useStore(s => (current ? s.messages[threadKey(current.post.id)] : undefined))
  if (!current) return <ThreadPanel />
  const { post } = current
  const moderator = username ? current.moderator : undefined
  const mayEdit = !!username && (username === post.author || moderator)
  // Older instances support post state changes but have no answer routes.
  const mayAnswer = mayEdit && moderator !== undefined && post.type === 'question'
  const button = (text: string, update: Update) => (
    <Button disabled={busy} onClick={() => void change(update)}>
      {text}
    </Button>
  )
  const stopped = !moderator && (post.locked || post.closed)
  return (
    <ThreadPanel
      follow={
        !username
          ? () => null
          : current.mode !== undefined
            ? scope => <HostedFollow scope={scope} post={post} onChange={changed} />
            : undefined
      }
      composer={
        stopped ? (
          <Surface pad="md" tone="plain" role="status" text="sm">
            {post.locked ? 'This post is locked.' : 'This post is closed.'}
          </Surface>
        ) : undefined
      }
      decorate={(key, head, content) => {
        const reply = Number(key)
        const accepted = reply === post.answer_id
        const author = head ? post.author : replies?.find(m => m.id === reply)?.author.username
        const tally = head ? post : current.tallies?.get(reply)
        return (
          <Stack gap="xs">
            {head && (
              <Surface tone="low" pad="sm" gap="xs">
                <h3 className="font-medium wrap-anywhere">
                  <Masked text={post.title} />
                </h3>
                <Row gap="xs" wrap look="wrap-anywhere empty:hidden">
                  {post.locked && <span>Locked</span>}
                  {post.closed && <span>Closed</span>}
                  {post.archived && <span>Archived</span>}
                  {!!post.slowmode_seconds && <span>Reply delay {post.slowmode_seconds}s</span>}
                  {post.faq !== null && (
                    <span>
                      FAQ {post.faq + 1} <Masked text={post.faq_question ?? ''} />
                    </span>
                  )}
                  {post.answer_id !== null && (
                    <Button
                      onClick={() =>
                        void account.store
                          .getState()
                          .openMessage(post.answer_id!, 'push', undefined, post.id)
                      }
                    >
                      View accepted answer
                    </Button>
                  )}
                  {mayAnswer && post.answer_id !== null && button('Clear answer', null)}
                  {mayEdit &&
                    (!post.locked || moderator) &&
                    (!post.closed || moderator || post.closed_by_author !== false) &&
                    button(post.closed ? 'Reopen' : 'Close post', { closed: !post.closed })}
                  {mayEdit &&
                    button(post.archived ? 'Unarchive' : 'Archive', { archived: !post.archived })}
                  {moderator &&
                    button(post.locked ? 'Unlock' : 'Lock post', { locked: !post.locked })}
                  {moderator &&
                    button(post.pinned === null ? 'Pin to forum' : 'Unpin', {
                      pin_position: post.pinned === null ? 0 : null,
                    })}
                  {moderator &&
                    button(post.faq === null ? 'Add to FAQ' : 'Remove from FAQ', {
                      faq: post.faq === null ? { position: 0 } : null,
                    })}
                </Row>
                {current.mode !== undefined && (
                  <HostedWiki
                    post={post}
                    moderator={!!moderator}
                    busy={busy}
                    change={change}
                    changed={changed}
                  />
                )}
                {username && current.mode !== undefined && (
                  <HostedMove key={post.id} post={post} moderator={!!moderator} busy={busy} />
                )}
                {current.config && mayEdit && (!post.locked || moderator) && (
                  <HostedPostEditor
                    key={JSON.stringify([
                      post.title,
                      post.type,
                      post.tags,
                      post.faq,
                      post.faq_question,
                      post.pinned,
                      post.slowmode_seconds,
                    ])}
                    post={post}
                    moderator={!!moderator}
                    config={current.config}
                    busy={busy}
                    change={change}
                  />
                )}
                {error && (
                  <p role="alert" className="text-sm text-error">
                    {error}
                  </p>
                )}
              </Surface>
            )}
            {content}
            {!head && author === post.author && (
              <span className="text-xs font-medium">Original poster</span>
            )}
            {tally && (
              <HostedVote
                tally={tally}
                mode={current.mode}
                canVote={current.canVote}
                own={!author || username === author}
                onChange={vote}
              />
            )}
            {!head && (accepted || mayAnswer) && (
              <Row gap="xs" wrap>
                {accepted ? (
                  <span className="text-sm font-medium text-primary">Accepted answer</span>
                ) : (
                  button(post.solved ? 'Replace accepted answer' : 'Accept answer', reply)
                )}
              </Row>
            )}
          </Stack>
        )
      }}
    />
  )
}
