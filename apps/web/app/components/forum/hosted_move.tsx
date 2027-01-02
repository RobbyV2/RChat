'use client'

import { useEffect, useState } from 'react'
import { useShallow } from 'zustand/react/shallow'
import type { ForumConfig, PostPage, PostSummary } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { postChanged, postChoices, selectedType } from '../../lib/forum/hosted'
import { FORUM_LIMIT } from '../../lib/forum/rules'
import { hostedSwitches } from '../../lib/place/features'
import { useMask } from '../../lib/store'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { NameSelect } from '../name'
import { fieldCls, FieldError } from '../ui'
import { Pick, Tags } from './fields'
import { hostedTags } from './hosted_controls'

type Action = 'move' | 'share'
type Props = { post: PostSummary; moderator: boolean; busy: boolean }

export function HostedMove({ post, moderator, busy }: Props) {
  const account = useAccount()
  const mask = useMask()
  const [action, setAction] = useState<Action | null>(null)
  const [id, choose] = useState(0)
  const [saving, setSaving] = useState(false)
  const servers = useStore(s => s.servers)
  const server = useStore(s =>
    s.view?.kind === 'channel' && s.view.channelId === post.channel_id ? s.view.server : null
  )
  const source = server ? servers[server]?.channels.find(c => c.id === post.channel_id) : null
  // Only local hosted memberships. A public preview may also be present in servers.
  const joined = useStore(useShallow(s => (s.guest ? [] : (s.me?.servers.map(m => m.name) ?? []))))
  const blocked = useStore(
    s =>
      s.panel?.kind !== 'thread' ||
      s.panel.root.id !== post.id ||
      s.panel.root.channel_id !== post.channel_id ||
      !!(s.panel.root.e2ee || s.panel.root.expires_at || s.panel.root.unreadable)
  )
  const forwards = useStore(
    useShallow(s =>
      joined.flatMap(
        name =>
          servers[name]?.channels.filter(
            c => c.kind === 'forum' && hostedSwitches(s, name, c.id).part('forwarding') !== null
          ) ?? []
      )
    )
  )
  if (
    !server ||
    !source ||
    source.kind !== 'forum' ||
    !joined.includes(server) ||
    servers[server].seal?.on ||
    post.op_deleted ||
    blocked
  )
    return null

  const targets = joined.flatMap(name => {
    const detail = servers[name]
    if (!detail || detail.seal?.on) return []
    return detail.channels
      .filter(c => c.kind === 'forum' && c.id !== source.id && (!source.sensitive || c.sensitive))
      .map(channel => ({ channel, detail }))
  })
  const moves = moderator ? targets.filter(t => t.detail.name === server) : []
  const shares = forwards.includes(source)
    ? targets.filter(
        ({ channel, detail }) =>
          forwards.includes(channel) &&
          channel.member_posts !== false &&
          !detail.read_only?.includes(channel.id)
      )
    : []
  if (!moves.length && !shares.length) return null
  const offered = action === 'move' ? moves : shares
  const target = offered.find(t => t.channel.id === id)
  const pick = (next: Action | null) => {
    choose(0)
    setAction(next)
  }
  const done = (changed: PostSummary) => {
    if (action === 'move') postChanged(account, post)
    postChanged(account, changed)
    pick(null)
    const state = account.store.getState()
    if (!target || state.panel?.kind !== 'thread' || state.panel.root.id !== post.id) return
    if (action === 'move') state.closePanel()
    void state.openMessage(
      changed.id,
      'push',
      {
        kind: 'channel',
        server: target.detail.name,
        channelId: changed.channel_id,
      },
      'root'
    )
  }
  return (
    <Stack gap="xs">
      <Row gap="xs" wrap>
        {!!shares.length && (
          <Button
            disabled={busy || saving}
            aria-pressed={action === 'share'}
            variant={action === 'share' ? 'tonal' : 'text'}
            onClick={() => pick('share')}
          >
            Share to forum
          </Button>
        )}
        {!!moves.length && (
          <Button
            disabled={busy || saving}
            aria-pressed={action === 'move'}
            variant={action === 'move' ? 'tonal' : 'text'}
            onClick={() => pick('move')}
          >
            Move post
          </Button>
        )}
        {action && (
          <Button disabled={saving} onClick={() => pick(null)}>
            Cancel
          </Button>
        )}
      </Row>
      {action && offered.length > 0 && (
        <Stack gap="xs">
          <Stack as="label" text="sm" gap="2xs">
            Destination forum
            <NameSelect
              value={target?.channel.id ?? 0}
              disabled={saving || busy}
              onChange={e => choose(Number(e.currentTarget.value))}
            >
              <option value={0}>Choose a forum</option>
              {offered.map(({ channel, detail }) => (
                <option key={channel.id} value={channel.id}>
                  {mask(detail.display_name)} / #{mask(channel.name)}
                  {channel.sensitive ? ' (sensitive)' : ''}
                </option>
              ))}
            </NameSelect>
          </Stack>
          {target && (
            <Confirm
              key={JSON.stringify([
                action,
                id,
                target.channel.sensitive,
                target.channel.my_perms?.toString(),
                target.detail.my_perms?.toString(),
                target.detail.my_role_ids,
              ])}
              action={action}
              post={post}
              server={target.detail.name}
              channel={target.channel.id}
              disabled={busy || saving}
              saving={setSaving}
              done={done}
            />
          )}
        </Stack>
      )}
    </Stack>
  )
}

function Confirm({
  action,
  post,
  server,
  channel,
  disabled,
  saving,
  done,
}: {
  action: Action
  post: PostSummary
  server: string
  channel: number
  disabled: boolean
  saving(busy: boolean): void
  done(post: PostSummary): void
}) {
  const account = useAccount()
  const move = action === 'move'
  const [error, setError] = useState<string | null>(null)
  const [target, setTarget] = useState<{ page: PostPage; config?: ForumConfig } | null>(null)
  const [title, setTitle] = useState(post.title)
  const [tags, setTags] = useState<string[]>([])
  const [type, setType] = useState('')
  useEffect(() => {
    const controller = new AbortController()
    const request = { path: { id: channel }, signal: controller.signal }
    const viewing = account.viewing
    const destination = viewing.instanceTarget(account.store.getState(), server, channel)
    const load = async () => {
      // The permission check is a forum page, so ask before fetching even one post.
      if (!destination || !(await viewing.requestViewing(destination))) {
        if (!request.signal.aborted) setError('Choose a forum you can view.')
        return
      }
      if (request.signal.aborted) return
      const [page, config] = await Promise.all([
        sendTo(account, ask.call(ops.forum_posts_list, { ...request, query: { limit: 1 } })),
        move ? undefined : sendTo(account, ask.call(ops.forum_get, request)),
      ])
      if (!request.signal.aborted && viewing.canView(destination)) setTarget({ page, config })
    }
    void load().catch(() => {
      if (!request.signal.aborted) setError('Could not load this forum.')
    })
    return () => {
      controller.abort()
      if (destination) viewing.cancelViewing(destination)
    }
  }, [account, server, channel, move])
  if (!target) return <p role="status">{error ?? 'Checking forum permissions…'}</p>
  const choices = target.config && postChoices(target.config, target.page)
  if (move ? !target.page.moderator : !choices?.canPost)
    return (
      <p role="status">
        {move ? 'You must moderate both forums.' : 'You cannot start a post here.'}
      </p>
    )
  const kind = selectedType(choices?.types ?? [], type, target.config?.default_type)
  const tooLong = Array.from(title.trim()).length > FORUM_LIMIT.title
  const valid =
    move || (kind && title.trim() && !tooLong && (!target.config?.require_tag || tags.length > 0))
  const submit = async () => {
    if (disabled || !valid) return
    const destination = account.viewing.instanceTarget(account.store.getState(), server, channel)
    if (!destination || !account.viewing.canView(destination)) {
      setError('Choose a forum you can view.')
      return
    }
    const mark = account.lifetime.sessionMark()
    saving(true)
    setError(null)
    try {
      const path = { id: post.id }
      const request = move
        ? ask.call(ops.forum_post_move, { path, body: { channel_id: channel } })
        : ask.call(ops.forum_post_share, {
            path,
            body: {
              channel_id: channel,
              title: title.trim(),
              type: kind?.type,
              tags: tags.map(Number),
            },
          })
      const changed = await sendTo(account, request)
      if (!mark.aborted) done(changed)
    } catch (cause) {
      if (!mark.aborted)
        setError(cause instanceof Error ? cause.message : 'Could not update the post.')
    } finally {
      saving(false)
    }
  }
  return (
    <Stack gap="xs">
      {move ? (
        <p className="text-sm">
          Everyone who can read the destination forum will see the post and all replies. Moving
          removes tags, pins and FAQ placement.
        </p>
      ) : (
        choices &&
        kind && (
          <>
            <p className="text-sm">
              Share a copy of the opening message and its original title. Replies stay here.
            </p>
            <input
              aria-label="Shared post title"
              aria-invalid={tooLong}
              className={fieldCls}
              value={title}
              disabled={disabled}
              onChange={e => setTitle(e.currentTarget.value)}
            />
            {tooLong && <FieldError message={`Use at most ${FORUM_LIMIT.title} characters.`} />}
            <Pick
              label="Post type"
              value={kind.type}
              choices={choices.types.map(t => t.type)}
              onChange={setType}
            />
            {target.config?.require_tag && (
              <span className="text-sm">Choose at least one tag.</span>
            )}
            {!!choices.tags.length && (
              <Tags
                options={hostedTags(choices.tags)}
                values={tags}
                onChange={setTags}
                limit={FORUM_LIMIT.attached}
              />
            )}
          </>
        )
      )}
      <FieldError message={error} />
      <Button disabled={disabled || !valid} onClick={() => void submit()}>
        {move ? 'Move with replies' : 'Share post'}
      </Button>
    </Stack>
  )
}
