'use client'

import { useEffect, useState } from 'react'
import { plural } from '../../lib/bytes'
import { displayed, type Download } from '../../lib/offline/download'
import { savedPosts, savedThread, type SavedPost } from '../../lib/offline/forum'
import type { DownloadStore } from '../../lib/platform/web_downloads'
import { personCalled } from '../../lib/names'
import { replaceSpoilers } from '../../lib/spoilers'
import { Button, ListRow, Select, TextField } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { Masked } from '../ui'

type Reader = Pick<DownloadStore, 'scan'>
const PAGE = 50
const preview = (s: string) => (
  <Covered what="preview">
    <Masked text={replaceSpoilers(s, () => '[spoiler]')} />
  </Covered>
)
const voteText = (vote?: number | null) =>
  vote === 1 ? 'Upvoted' : vote === -1 ? 'Downvoted' : null

// This reader is also mounted before sign-in succeeds, when the instance is down.
// No network or active channel is needed to open a saved post or its replies.
export function DownloadedForum({
  reader,
  copy,
  initialPost,
}: {
  reader: Reader
  copy: Download
  initialPost?: number
}) {
  const config = displayed(copy).forum
  const [faq, setFaq] = useState(false)
  const [tag, setTag] = useState<number | null>(null)
  const [text, setText] = useState('')
  const [post, setPost] = useState<number | null>(initialPost ?? null)
  const [limit, setLimit] = useState(PAGE)
  const [posts, setPosts] = useState<SavedPost[]>([])
  const [thread, setThread] = useState<Awaited<ReturnType<typeof savedThread>>>(null)
  const [busy, setBusy] = useState(true)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    const task = new AbortController()
    const { signal } = task
    setBusy(true)
    setFailed(false)
    void (async () => {
      if (copy.denied || !config) throw new Error('Unavailable')
      if (post === null) {
        const pages = reader.scan(copy, { root: null, text: text.trim(), signal })
        const rows = await savedPosts(pages, faq, tag, limit + 1)
        if (!signal.aborted) setPosts(rows)
      } else {
        const result = await savedThread(
          before => reader.scan(copy, { post, before, signal }),
          post,
          limit
        )
        if (!signal.aborted) setThread(result)
      }
    })()
      .catch(() => {
        if (!signal.aborted) setFailed(true)
      })
      .finally(() => {
        if (!signal.aborted) setBusy(false)
      })
    return () => task.abort()
  }, [reader, copy, config, post, faq, text, tag, limit])

  if (!config || copy.denied) return <p role="alert">This forum copy is unavailable.</p>
  const details = (row: SavedPost) => {
    const p = row.post
    return [
      p.type,
      p.pinned !== null && 'Pinned',
      p.locked && 'Locked',
      p.closed && 'Closed',
      p.archived && 'Archived',
      p.solved && 'Solved',
      p.wiki && 'Wiki',
      ...(config.tags ?? [])
        .filter(t => p.tags.includes(t.id))
        .map(t => [t.emoji, t.name].filter(Boolean).join(' ')),
      row.follow === 'mentions' ? 'Following mentions' : row.follow && 'Following',
      voteText(row.vote),
      config.votes && config.votes !== 'off' && 'Score ' + p.score,
    ]
      .filter(Boolean)
      .join(' · ')
  }
  const show = (id: number | null) => {
    setPost(id)
    setLimit(PAGE)
  }
  const selected = thread?.messages[0]?.offlineForum
  const more = post === null ? posts.length > limit : thread?.more
  return (
    <Stack gap="sm">
      <p className="text-sm text-on-surface-variant">Downloaded forum · Read-only</p>
      {post === null ? (
        <>
          {config.guidelines && (
            <details>
              <summary>Posting guidelines</summary>
              <p className="whitespace-pre-wrap break-words">{preview(config.guidelines)}</p>
            </details>
          )}
          <Row gap="xs" wrap>
            <Button
              aria-pressed={!faq}
              variant={!faq ? 'tonal' : 'text'}
              onClick={() => {
                setFaq(false)
                setLimit(PAGE)
              }}
            >
              Posts
            </Button>
            <Button
              aria-pressed={faq}
              variant={faq ? 'tonal' : 'text'}
              onClick={() => {
                setFaq(true)
                setLimit(PAGE)
              }}
            >
              FAQ
            </Button>
          </Row>
          {!!config.tags?.length && (
            <Select
              label="Filter by tag"
              value={tag ?? ''}
              onChange={e => {
                setTag(e.currentTarget.value ? Number(e.currentTarget.value) : null)
                setLimit(PAGE)
              }}
            >
              <option value="">All tags</option>
              {config.tags.map(t => (
                <option key={t.id} value={t.id}>
                  {t.emoji} {t.name}
                </option>
              ))}
            </Select>
          )}
          <TextField
            label="Search downloaded posts"
            value={text}
            onChange={e => {
              setText(e.currentTarget.value)
              setLimit(PAGE)
            }}
          />
        </>
      ) : (
        <Button place="self-start" onClick={() => show(null)}>
          Back to {faq ? 'FAQ' : 'posts'}
        </Button>
      )}
      {busy ? (
        <p role="status">Reading saved posts…</p>
      ) : failed ? (
        <p role="alert">This forum copy could not be read.</p>
      ) : post !== null ? (
        selected?.post && selected.post.id === post ? (
          <>
            <h3 className="font-semibold break-words">{preview(selected.post.title)}</h3>
            <p className="text-xs text-on-surface-variant wrap-anywhere">
              {preview(details({ ...selected, post: selected.post }))}
            </p>
            {selected.post.answer_id !== null &&
              thread?.messages[1]?.id !== selected.post.answer_id && (
                <p role="status">The accepted answer isn’t in this copy.</p>
              )}
            {thread?.messages.map(m => (
              <Surface key={m.id} as="article" tone="low" pad="sm" gap="xs">
                <Row wrap gap="xs" align="baseline" lineGap="3xs">
                  <Name
                    of={personCalled(m.author.display_name, m.author.username)}
                    fit
                    look="truncate"
                    place="max-w-full"
                  />
                  <span className="text-xs text-on-surface-variant">
                    {new Date(m.created_at * 1000).toLocaleString()}
                    {m.id === selected.post?.answer_id && ' · Accepted answer'}
                    {m.thread_root_id && m.offlineForum?.vote
                      ? ' · ' + voteText(m.offlineForum.vote)
                      : ''}
                  </span>
                </Row>
                <p dir="auto" className="text-sm whitespace-pre-wrap break-words">
                  {preview(m.content)}
                </p>
              </Surface>
            ))}
          </>
        ) : (
          <p role="status">This post isn’t in the downloaded copy.</p>
        )
      ) : posts.length ? (
        posts.slice(0, limit).map(row => (
          <ListRow
            key={row.id}
            variant="card"
            wrap
            label={preview((faq && row.faq_question) || row.post.title || '(Untitled post)')}
            description={
              <Stack as="span" gap="3xs">
                <Row as="span" wrap gap="xs" align="baseline" lineGap="3xs">
                  <Name of={personCalled(row.post.author)} fit look="truncate" place="max-w-full" />
                  <span>{plural(row.post.reply_count, 'reply', 'replies')}</span>
                </Row>
                {preview(details(row))}
              </Stack>
            }
            onClick={() => show(row.id)}
          />
        ))
      ) : (
        <p role="status">
          {faq ? 'No matching FAQ entries in this copy.' : 'No matching posts in this copy.'}
        </p>
      )}
      {!busy && !failed && more && (
        <Button onClick={() => setLimit(limit + PAGE)}>
          {post === null ? 'Show more posts' : 'Earlier replies'}
        </Button>
      )}
    </Stack>
  )
}
