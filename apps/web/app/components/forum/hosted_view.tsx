'use client'

import { MessageSquare, Plus, RefreshCw } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Button, CheckRow, ListRow } from '../controls'
import { Name } from '../name'
import { Grid, Row, Stack, Surface } from '../layout'
import { fieldCls, FieldError, Masked } from '../ui'
import { ask, ops, sendTo } from '../../lib/asks'
import { personCalled } from '../../lib/names'
import { useAccount, useStore } from '../../lib/client/react'
import type { ForumConfig, PostPage, PostSummary } from '../../lib/api/gen'
import {
  appendPosts,
  hostedFilters,
  onPostChange,
  postChanged,
  postChoices,
  selectedType,
} from '../../lib/forum/hosted'
import { STATUSES, WINDOWS, type Window } from '../../lib/forum/query'
import { FORUM_LIMIT, isPostType, type Sort } from '../../lib/forum/rules'
import { Pick, Tags } from './fields'
import { HostedVote, hostedTags } from './hosted_controls'
import { HostedSettings } from './hosted_settings'
import { draftError, draftRequest, emptyDraft } from '../../lib/polls'
import { draftKey, openDraft } from '../../lib/forum/drafts'
import { keepsPhotoDetails } from '../../lib/photo_details'

type Props = { server: string; channelId: number }

export function HostedForumView(props: Props) {
  const account = useAccount()
  return (
    <Board key={JSON.stringify([account.renderKey, props.server, props.channelId])} {...props} />
  )
}

function Board({ server, channelId }: Props) {
  const account = useAccount()
  const username = useStore(s => (!s.guest ? s.me?.username : undefined))
  const privateDevice = useStore(s =>
    !s.streamer && s.e2ee.device?.state === 'active' && s.e2ee.device.shared === false
      ? s.e2ee.device.id
      : undefined
  )
  const instance = useStore(s => s.instance?.id)
  const mark = account.lifetime.sessionMark()
  const draft = useMemo(() => {
    if (!privateDevice || !instance || !username) return null
    const origin = account.conn.origin
    const key = draftKey(
      account.conn,
      {
        account: JSON.stringify([instance, username]),
        device: privateDevice,
        kind: 'hosted',
        server,
      },
      String(channelId)
    )
    return openDraft(key, () => {
      const s = account.store.getState()
      return (
        !mark.aborted &&
        account.conn.origin === origin &&
        !s.guest &&
        !s.streamer &&
        s.me?.username === username &&
        s.instance?.id === instance &&
        s.e2ee.device?.id === privateDevice &&
        s.e2ee.device.state === 'active' &&
        s.e2ee.device.shared === false &&
        s.view?.kind === 'channel' &&
        s.view.channelId === channelId &&
        s.view.server === server &&
        !!s.servers[server]?.channels.some(c => c.id === channelId && c.kind === 'forum')
      )
    })
  }, [account, mark, server, channelId, privateDevice, instance, username])
  const [draftErrorText, setDraftError] = useState<string | null>(null)
  const roles = useStore(s => s.servers[server]?.my_role_ids?.join(','))
  const rights = useStore(s => s.servers[server]?.my_perms)
  const request = useRef<AbortController | null>(null)
  const [sort, setSort] = useState<Sort | null>(null)
  const [period, setPeriod] = useState<Window>('week')
  const [status, setStatus] = useState<(typeof STATUSES)[number] | 'faq'>('active')
  const [search, setSearch] = useState('')
  const [term, setTerm] = useState('')
  useEffect(() => account.time.after(350, () => setTerm(search.trim())), [account, search])
  const [page, setPage] = useState<PostPage | null>(null)
  const [config, setConfig] = useState<ForumConfig | null>(null)
  const [title, setTitle] = useState(draft?.initial?.title ?? '')
  const [edited, setEdited] = useState<string | null>(draft?.initial?.body ?? null)
  const [postType, setPostType] = useState<string>(draft?.initial?.ptype ?? '')
  const [postTags, setPostTags] = useState<number[]>(draft?.initial?.tags.map(Number) ?? [])
  const [answers, setAnswers] = useState(draft?.initial?.choices ?? '')
  const [allowReplies, setAllowReplies] = useState(draft?.initial?.replies ?? true)
  const [file, setFile] = useState<File | null>(null)
  const [spoiler, setSpoiler] = useState(false)
  const [settings, setSettings] = useState(false)
  const [layout, setLayout] = useState<'list' | 'gallery' | null>(null)
  const [following, setFollowing] = useState(false)
  const [author, setAuthor] = useState('')
  const [by, setBy] = useState('')
  useEffect(
    () => account.time.after(350, () => setBy(author.trim().toLowerCase())),
    [account, author]
  )
  const [filterType, setFilterType] = useState('')
  const [filterTags, setFilterTags] = useState<string[]>([])
  const [match, setMatch] = useState<'any' | 'all'>('any')
  const [compose, setCompose] = useState(false)
  const [busy, setBusy] = useState(true)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(
    async (more?: { cursor: string; order: Sort }) => {
      request.current?.abort()
      const task = new AbortController()
      request.current = task
      const signal = task.signal
      setBusy(true)
      setError(null)
      try {
        const nextConfig = await sendTo(
          account,
          ask.call(ops.forum_get, { path: { id: channelId }, signal })
        )
        if (signal.aborted) return
        const { order, type } = hostedFilters(nextConfig, sort, filterType, null)
        const available = filterTags.filter(t => nextConfig.tags?.some(tag => String(tag.id) === t))
        if (type !== filterType || available.length !== filterTags.length) {
          setFilterType(type)
          setFilterTags(available)
          return
        }
        // A voting or default-sort change can invalidate an older cursor.
        const cursor = more?.order === order ? more.cursor : undefined
        const nextPage = await sendTo(
          account,
          ask.call(ops.forum_posts_list, {
            path: { id: channelId },
            signal,
            query: {
              limit: 50,
              status,
              cursor,
              sort: order,
              window: order === 'top' ? period : undefined,
              q: term || undefined,
              type: filterType || undefined,
              tags: filterTags.join(',') || undefined,
              match: filterTags.length > 1 ? match : undefined,
              following: username && following ? true : undefined,
              author: by || undefined,
            },
          })
        )
        if (signal.aborted) return
        if (!cursor && username) {
          const state = account.store.getState()
          const scope = 'c' + channelId
          const latest = state.reads[scope]?.latest
          if (latest && state.view?.kind === 'channel' && state.view.channelId === channelId)
            state.markRead(scope, latest)
        }
        const choices = postChoices(nextConfig, nextPage)
        setConfig(nextConfig)
        setPage(current => (cursor && current ? appendPosts(current, nextPage) : nextPage))
        setPostTags(current => current.filter(id => choices.tags.some(t => t.id === id)))
        if (!choices.canPost) setCompose(false)
      } catch (cause) {
        if (signal.aborted) return
        if (!more) {
          setPage(null)
          setConfig(null)
        }
        setError(cause instanceof Error ? cause.message : 'The forum could not be loaded.')
      } finally {
        if (!signal.aborted) setBusy(false)
      }
    },
    [
      account,
      channelId,
      filterTags,
      match,
      filterType,
      sort,
      status,
      period,
      term,
      by,
      following,
      username,
    ]
  )

  useEffect(() => {
    void load()
    const stop = onPostChange(account, changed => {
      if (changed.channel_id === channelId) void load()
    })
    return () => {
      request.current?.abort()
      stop()
    }
  }, [load, account, channelId, roles, rights])

  const open = (post: PostSummary) => {
    if (post.unread) {
      const seen = (item: PostSummary) => (item.id === post.id ? { ...item, unread: false } : item)
      setPage(p => p && { ...p, pinned: p.pinned.map(seen), posts: p.posts.map(seen) })
    }
    void account.store.getState().openMessage(
      post.id,
      'push',
      {
        kind: 'channel',
        server,
        channelId,
      },
      'root'
    )
  }

  const choices = config && page ? postChoices(config, page) : null
  const kind = selectedType(choices?.types ?? [], postType, config?.default_type)
  const content = edited ?? kind?.template ?? ''
  const tooLong = Array.from(title.trim()).length > FORUM_LIMIT.title
  const poll =
    kind?.type === 'poll'
      ? {
          ...emptyDraft(),
          question: content.trim(),
          options: answers.split('\n').map(text => ({ text, emoji: null })),
        }
      : null
  const problem = poll
    ? draftError(poll)
    : kind?.type === 'media' && !file
      ? 'Choose an image or video.'
      : kind?.type === 'link' && !/https?:\/\/\S+/iu.test(content)
        ? 'Include a link.'
        : null
  const valid =
    !!title.trim() &&
    !tooLong &&
    (!!content.trim() || kind?.type === 'media') &&
    !problem &&
    (!config?.require_tag || !!postTags.length)
  useEffect(() => {
    if (!draft || !compose || saving || !isPostType(kind?.type)) return
    setDraftError(
      draft.change({
        v: 1,
        title,
        body: content,
        ptype: kind.type,
        tags: postTags.map(String),
        choices: answers,
        replies: allowReplies,
      })
    )
  }, [draft, compose, saving, kind?.type, title, content, postTags, answers, allowReplies])
  const suggestions =
    title.trim().length < 3
      ? []
      : [...(page?.pinned ?? []), ...(page?.posts ?? [])]
          .filter(post =>
            title
              .toLowerCase()
              .split(/\s+/)
              .some(
                word =>
                  word.length >= 3 && (post.faq_question ?? post.title).toLowerCase().includes(word)
              )
          )
          .sort((a, b) => Number(b.faq !== null) - Number(a.faq !== null))
          .slice(0, 5)
  const create = async () => {
    if (!choices?.canPost || !kind || !valid || saving) return
    setSaving(true)
    setError(null)
    try {
      const media =
        kind.type === 'media' && file
          ? await sendTo(
              account,
              ask.uploadMedia(file, 'c:' + channelId, {
                keep: keepsPhotoDetails(account.conn, username),
                signal: mark,
              })
            )
          : null
      if (mark.aborted) return
      const created = await sendTo(
        account,
        ask.call(ops.forum_posts_create, {
          path: { id: channelId },
          body: {
            title: title.trim(),
            content: content.trim(),
            tags: postTags,
            type: kind.type,
            ...(kind.type === 'announcement' ? { allow_replies: allowReplies } : {}),
            ...(poll ? { poll: draftRequest(poll) } : {}),
            ...(media ? { media_id: media.id, media_spoiler: spoiler } : {}),
          },
        })
      )
      if (mark.aborted) return
      setDraftError(draft?.change(null) ?? null)
      setAnswers('')
      setAllowReplies(true)
      setFile(null)
      setSpoiler(false)
      setTitle('')
      setEdited(null)
      setPostType('')
      setPostTags([])
      setCompose(false)
      postChanged(account, created)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'The post could not be created.')
    } finally {
      setSaving(false)
    }
  }

  const posts = [...(page?.pinned ?? []), ...(page?.posts ?? [])]
  const types = config?.types ?? []
  const { sorts, order: selectedOrder } = hostedFilters(config, sort, filterType, null)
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
            {username && page?.can_manage && (
              <Button onClick={() => setSettings(true)}>Forum settings</Button>
            )}
            {username && choices?.canPost && (
              <Button icon={Plus} disabled={saving} onClick={() => setCompose(current => !current)}>
                New post
              </Button>
            )}
          </Row>
        </Row>
        {username && settings && config && page?.can_manage && (
          <HostedSettings
            id={channelId}
            server={server}
            config={config}
            refresh={load}
            close={() => setSettings(false)}
          />
        )}
        {config?.guidelines && (
          <Surface tone="low" pad="sm" radius="md">
            <p className="whitespace-pre-wrap text-sm text-on-surface-variant">
              <Masked text={config.guidelines} />
            </p>
          </Surface>
        )}
        <Row gap="sm" wrap>
          <Pick
            label="Layout"
            choices={['list', 'gallery'] as const}
            value={layout ?? config?.layout ?? 'list'}
            onChange={value => setLayout(value as 'list' | 'gallery')}
          />
          <Pick<typeof status>
            label="Status"
            choices={[...STATUSES, 'faq'] as const}
            value={status}
            onChange={setStatus}
            name={value =>
              value === 'faq'
                ? 'FAQ'
                : value === 'unsolved'
                  ? 'Unanswered'
                  : value[0].toUpperCase() + value.slice(1).replaceAll('_', ' ')
            }
          />
          {status !== 'faq' && (
            <Pick<Sort> label="Sort by" choices={sorts} value={selectedOrder} onChange={setSort} />
          )}
          {status !== 'faq' && selectedOrder === 'top' && (
            <Pick<Window>
              label="Time period"
              choices={WINDOWS}
              value={period}
              onChange={setPeriod}
            />
          )}
          <input
            type="search"
            value={search}
            onChange={e => setSearch(e.currentTarget.value)}
            maxLength={256}
            aria-label="Search this forum"
            placeholder="Search this forum"
            className={fieldCls}
          />
          <input
            type="search"
            aria-label="Filter by author"
            placeholder="Author"
            value={author}
            maxLength={128}
            className={fieldCls}
            onChange={e => setAuthor(e.target.value)}
          />
          {username && page?.votes !== undefined && (
            <Button
              aria-pressed={following}
              variant={following ? 'tonal' : 'text'}
              onClick={() => setFollowing(f => !f)}
            >
              Following
            </Button>
          )}
        </Row>
        {(types.length > 1 || filterType || tags.length > 0) && (
          <Row gap="sm" wrap>
            {(types.length > 1 || filterType) && (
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
            <Tags values={filterTags} options={hostedTags(tags)} onChange={setFilterTags} />
            {filterTags.length > 1 && (
              <Pick
                label="Match tags"
                choices={['any', 'all'] as const}
                value={match}
                onChange={value => setMatch(value as 'all' | 'any')}
              />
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
        {username && compose && choices?.canPost && (
          <Surface tone="high" pad="md" radius="lg">
            <Stack as="fieldset" disabled={saving} gap="sm">
              <label className="text-sm">
                <span className="font-medium">Title</span>
                <input
                  value={title}
                  maxLength={FORUM_LIMIT.title * 2}
                  onChange={event => setTitle(event.target.value)}
                  className={`${fieldCls} w-full`}
                />
                {tooLong && <span className="text-xs text-error">Use up to 150 characters.</span>}
              </label>
              {suggestions.length > 0 && (
                <Stack gap="xs">
                  <h3>Similar posts</h3>
                  {suggestions.map(post => (
                    <Button key={post.id} onClick={() => open(post)}>
                      {post.faq !== null ? 'FAQ · ' : ''}
                      <Masked text={post.faq_question ?? post.title} />
                    </Button>
                  ))}
                </Stack>
              )}
              {choices.types.length > 1 && (
                <label className="text-sm">
                  <span className="font-medium">Type</span>
                  <select
                    value={kind?.type ?? ''}
                    onChange={event => {
                      if (!edited || edited === kind?.template) setEdited(null)
                      setPostType(event.target.value)
                    }}
                    className={`${fieldCls} w-full`}
                  >
                    {choices.types.map(type => (
                      <option key={type.type} value={type.type}>
                        {type.type}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              {choices.tags.length > 0 && (
                <fieldset className="text-sm">
                  <legend className="font-medium">
                    Tags{config?.require_tag ? ' (required)' : ''}
                  </legend>
                  <Row gap="xs" wrap>
                    {choices.tags.map(tag => (
                      <label key={tag.id}>
                        <input
                          type="checkbox"
                          disabled={
                            !postTags.includes(tag.id) && postTags.length >= FORUM_LIMIT.attached
                          }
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
                <span className="font-medium">
                  {poll ? 'Poll question' : kind?.type === 'media' ? 'Caption (optional)' : 'Post'}
                </span>
                <textarea
                  value={content}
                  rows={5}
                  onChange={event => setEdited(event.target.value)}
                  className={`${fieldCls} min-h-32 w-full resize-y`}
                />
              </label>
              {kind?.type === 'announcement' && (
                <CheckRow label="Allow replies" checked={allowReplies} onChange={setAllowReplies} />
              )}
              {poll && (
                <label>
                  Poll choices, one per line
                  <textarea
                    className={fieldCls}
                    rows={4}
                    maxLength={4040}
                    value={answers}
                    onChange={e => setAnswers(e.target.value)}
                  />
                </label>
              )}
              {kind?.type === 'media' && (
                <>
                  <label>
                    Image or video
                    <input
                      type="file"
                      accept="image/*,video/*"
                      onChange={e => setFile(e.target.files?.[0] ?? null)}
                    />
                  </label>
                  {file && <Masked text={file.name} />}
                  <CheckRow
                    label="Hide media until revealed"
                    checked={spoiler}
                    onChange={setSpoiler}
                  />
                </>
              )}
              <FieldError message={problem} />
              <FieldError message={draftErrorText} />
              <Row gap="xs" justify="end">
                <Button onClick={() => setCompose(false)}>Cancel</Button>
                <Button
                  variant="filled"
                  busy={saving}
                  disabled={!valid}
                  onClick={() => void create()}
                >
                  Publish
                </Button>
              </Row>
            </Stack>
          </Surface>
        )}
        {!busy && !error && !posts.length && (
          <Surface tone="plain" pad="xl" align="center">
            <span className="text-on-surface-variant">
              {status === 'faq' ? 'No FAQ entries.' : 'No matching posts.'}
            </span>
          </Surface>
        )}
        <Grid gap="xs" cols={(layout ?? config?.layout) === 'gallery' ? 'cards' : 1}>
          {posts.map(post => (
            <Surface key={post.id} tone="low" pad="xs" gap="xs">
              <ListRow
                onClick={() => open(post)}
                variant="card"
                icon={MessageSquare}
                label={
                  <Masked
                    text={
                      (status === 'faq' && post.faq_question) || post.title || '(Untitled post)'
                    }
                  />
                }
                description={
                  <Row gap="xs">
                    {post.new && <span className="text-xs font-semibold text-primary">New</span>}
                    <Name of={personCalled(post.author)} />
                    <span className="text-xs text-on-surface-variant">
                      {[
                        post.type,
                        post.pinned !== null && 'Pinned',
                        post.solved && 'Solved',
                        post.locked && 'Locked',
                        post.closed && 'Closed',
                        post.archived && 'Archived',
                        post.faq !== null && 'FAQ',
                      ]
                        .filter(Boolean)
                        .join(' · ')}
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
                  <span
                    className={
                      post.unread
                        ? 'shrink-0 text-xs font-bold text-on-surface'
                        : 'shrink-0 text-xs text-on-surface-variant'
                    }
                  >
                    {post.reply_count} {post.reply_count === 1 ? 'reply' : 'replies'}
                  </span>
                }
              />
              <HostedVote
                tally={post}
                mode={page?.votes ?? config?.votes}
                canVote={page?.can_vote}
                own={username === post.author}
                onChange={t => postChanged(account, { ...post, ...t, score: t.ups - t.downs })}
              />
            </Surface>
          ))}
        </Grid>
        {page?.next_cursor && (
          <Button
            busy={busy}
            onClick={() => void load({ cursor: page.next_cursor!, order: selectedOrder })}
          >
            Show more posts
          </Button>
        )}
      </Stack>
    </Surface>
  )
}
