'use client'

import { MessageSquare, Plus, RefreshCw } from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'
import { Button, ListRow } from '../controls'
import { Name } from '../name'
import { Row, Stack, Surface } from '../layout'
import { fieldCls } from '../ui'
import { ask, ops, sendTo } from '../../lib/asks'
import { personCalled } from '../../lib/names'
import { useAccount } from '../../lib/client/react'
import { useStore } from '../../lib/store'
import type { PostPage, PostSummary } from '../../lib/api/gen'

type Props = { server: string; channelId: number }

export function HostedForumView({ server, channelId }: Props) {
  const account = useAccount()
  const [page, setPage] = useState<PostPage | null>(null)
  const [title, setTitle] = useState('')
  const [content, setContent] = useState('')
  const [compose, setCompose] = useState(false)
  const [busy, setBusy] = useState(true)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(async () => {
    setBusy(true)
    setError(null)
    try {
      setPage(
        await sendTo(
          account,
          ask.call(ops.forum_posts_list, {
            path: { id: channelId },
            query: { limit: 50, sort: 'activity', status: 'active' },
          })
        )
      )
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'The forum could not be loaded.')
    } finally {
      setBusy(false)
    }
  }, [account, channelId])

  useEffect(() => {
    void load()
  }, [load])

  const open = (post: PostSummary) => {
    void useStore.getState().openMessage(post.id, 'push', {
      kind: 'channel',
      server,
      channelId,
    })
  }

  const create = async () => {
    if (!title.trim() || !content.trim()) return
    setSaving(true)
    setError(null)
    try {
      await sendTo(
        account,
        ask.call(ops.forum_posts_create, {
          path: { id: channelId },
          body: { title: title.trim(), content: content.trim(), tags: [], type: 'discussion' },
        })
      )
      setTitle('')
      setContent('')
      setCompose(false)
      await load()
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'The post could not be created.')
    } finally {
      setSaving(false)
    }
  }

  const posts = [...(page?.pinned ?? []), ...(page?.posts ?? [])]
  return (
    <Surface tone="plain" radius="none" place="min-h-0 flex-1 overflow-y-auto" pad="md">
      <Stack gap="md" place="mx-auto w-full max-w-4xl">
        <Row gap="sm" justify="between" wrap>
          <Row gap="xs">
            <MessageSquare size={18} aria-hidden className="text-on-surface-variant" />
            <h2 className="font-semibold">Forum</h2>
          </Row>
          <Row gap="xs">
            <Button icon={RefreshCw} busy={busy} onClick={() => void load()}>
              Refresh
            </Button>
            <Button icon={Plus} onClick={() => setCompose(current => !current)}>
              New post
            </Button>
          </Row>
        </Row>
        {error && (
          <Surface tone="plain" pad="sm" radius="md">
            <span role="alert" className="text-sm text-error">
              {error}
            </span>
          </Surface>
        )}
        {compose && (
          <Surface tone="high" pad="md" radius="lg">
            <Stack gap="sm">
              <label className="text-sm">
                <span className="font-medium">Title</span>
                <input
                  value={title}
                  maxLength={150}
                  onChange={event => setTitle(event.target.value)}
                  className={`${fieldCls} w-full`}
                />
              </label>
              <label className="text-sm">
                <span className="font-medium">Post</span>
                <textarea
                  value={content}
                  rows={5}
                  onChange={event => setContent(event.target.value)}
                  className={`${fieldCls} min-h-32 w-full resize-y`}
                />
              </label>
              <Row gap="xs" justify="end">
                <Button onClick={() => setCompose(false)}>Cancel</Button>
                <Button variant="filled" busy={saving} onClick={() => void create()}>
                  Publish
                </Button>
              </Row>
            </Stack>
          </Surface>
        )}
        {!busy && !posts.length && (
          <Surface tone="plain" pad="xl" align="center">
            <span className="text-on-surface-variant">No posts yet.</span>
          </Surface>
        )}
        <Stack gap="xs">
          {posts.map(post => (
            <ListRow
              key={post.id}
              onClick={() => open(post)}
              variant="card"
              icon={MessageSquare}
              label={post.title || '(Untitled post)'}
              description={
                <Row gap="xs">
                  <Name of={personCalled(post.author)} />
                  <span className="text-xs text-on-surface-variant">
                    Score {post.score} · {post.type}
                  </span>
                </Row>
              }
              trailing={
                <span className="shrink-0 text-xs text-on-surface-variant">
                  {post.reply_count} {post.reply_count === 1 ? 'reply' : 'replies'}
                </span>
              }
            />
          ))}
        </Stack>
      </Stack>
    </Surface>
  )
}
