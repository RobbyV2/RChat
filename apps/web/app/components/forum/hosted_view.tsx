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
import type { ForumConfig, PostPage, PostSummary } from '../../lib/api/gen'

type Props = { server: string; channelId: number }

export function HostedForumView({ server, channelId }: Props) {
  const account = useAccount()
  const [page, setPage] = useState<PostPage | null>(null)
  const [config, setConfig] = useState<ForumConfig | null>(null)
  const [title, setTitle] = useState('')
  const [content, setContent] = useState('')
  const [postType, setPostType] = useState('')
  const [postTags, setPostTags] = useState<number[]>([])
  const [filterType, setFilterType] = useState('')
  const [filterTag, setFilterTag] = useState<number | null>(null)
  const [compose, setCompose] = useState(false)
  const [busy, setBusy] = useState(true)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(async () => {
    setBusy(true)
    setError(null)
    try {
      const [nextConfig, nextPage] = await Promise.all([
        sendTo(account, ask.call(ops.forum_get, { path: { id: channelId } })),
        sendTo(
          account,
          ask.call(ops.forum_posts_list, {
            path: { id: channelId },
            query: {
              limit: 50,
              sort: config?.sort ?? 'activity',
              status: 'active',
              type: filterType || undefined,
              tags: filterTag === null ? undefined : String(filterTag),
            },
          })
        ),
      ])
      setConfig(nextConfig)
      setPage(nextPage)
      setPostType(
        current => current || nextConfig.default_type || nextConfig.types?.[0]?.type || 'discussion'
      )
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'The forum could not be loaded.')
    } finally {
      setBusy(false)
    }
  }, [account, channelId, filterTag, filterType, config?.sort])

  useEffect(() => {
    void load()
  }, [load])

  const open = (post: PostSummary) => {
    void account.store.getState().openMessage(post.id, 'push', {
      kind: 'channel',
      server,
      channelId,
    })
  }

  const create = async () => {
    if (!title.trim() || !content.trim() || (config?.require_tag && !postTags.length)) return
    setSaving(true)
    setError(null)
    try {
      await sendTo(
        account,
        ask.call(ops.forum_posts_create, {
          path: { id: channelId },
          body: {
            title: title.trim(),
            content: content.trim(),
            tags: postTags,
            type: postType || config?.default_type || 'discussion',
          },
        })
      )
      setTitle('')
      setContent('')
      setPostTags([])
      setCompose(false)
      await load()
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'The post could not be created.')
    } finally {
      setSaving(false)
    }
  }

  const posts = [...(page?.pinned ?? []), ...(page?.posts ?? [])]
  const types = config?.types?.length
    ? config.types
    : [{ type: config?.default_type || 'discussion', template: null }]
  const tags = config?.tags ?? []
  const togglePostTag = (id: number) =>
    setPostTags(current =>
      current.includes(id) ? current.filter(tag => tag !== id) : [...current, id]
    )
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
        {config?.guidelines && (
          <Surface tone="low" pad="sm" radius="md">
            <p className="whitespace-pre-wrap text-sm text-on-surface-variant">
              {config.guidelines}
            </p>
          </Surface>
        )}
        {(types.length > 1 || tags.length > 0) && (
          <Row gap="sm" wrap>
            {types.length > 1 && (
              <label className="text-sm">
                <span className="sr-only">Filter by type</span>
                <select
                  value={filterType}
                  onChange={event => setFilterType(event.target.value)}
                  className={`${fieldCls} min-w-36`}
                >
                  <option value="">All types</option>
                  {types.map(type => (
                    <option key={type.type} value={type.type}>
                      {type.type}
                    </option>
                  ))}
                </select>
              </label>
            )}
            {tags.length > 0 && (
              <label className="text-sm">
                <span className="sr-only">Filter by tag</span>
                <select
                  value={filterTag === null ? '' : String(filterTag)}
                  onChange={event =>
                    setFilterTag(event.target.value ? Number(event.target.value) : null)
                  }
                  className={`${fieldCls} min-w-36`}
                >
                  <option value="">All tags</option>
                  {tags.map(tag => (
                    <option key={tag.id} value={tag.id}>
                      {tag.emoji ? `${tag.emoji} ` : ''}
                      {tag.name}
                    </option>
                  ))}
                </select>
              </label>
            )}
          </Row>
        )}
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
              {types.length > 1 && (
                <label className="text-sm">
                  <span className="font-medium">Type</span>
                  <select
                    value={postType}
                    onChange={event => setPostType(event.target.value)}
                    className={`${fieldCls} w-full`}
                  >
                    {types.map(type => (
                      <option key={type.type} value={type.type}>
                        {type.type}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              {tags.length > 0 && (
                <fieldset className="text-sm">
                  <legend className="font-medium">
                    Tags{config?.require_tag ? ' (required)' : ''}
                  </legend>
                  <Row gap="xs" wrap>
                    {tags.map(tag => (
                      <label key={tag.id}>
                        <input
                          type="checkbox"
                          checked={postTags.includes(tag.id)}
                          onChange={() => togglePostTag(tag.id)}
                        />
                        <span>
                          {tag.emoji ? `${tag.emoji} ` : ''}
                          {tag.name}
                        </span>
                      </label>
                    ))}
                  </Row>
                  {config?.require_tag && !postTags.length && (
                    <p className="text-xs text-error">Pick at least one tag.</p>
                  )}
                </fieldset>
              )}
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
                <Button
                  variant="filled"
                  busy={saving}
                  disabled={!!config?.require_tag && !postTags.length}
                  onClick={() => void create()}
                >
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
                  {post.tags.length > 0 && (
                    <span className="text-xs text-on-surface-variant">
                      ·{' '}
                      {post.tags
                        .map(id => tags.find(tag => tag.id === id)?.name ?? `#${id}`)
                        .join(', ')}
                    </span>
                  )}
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
