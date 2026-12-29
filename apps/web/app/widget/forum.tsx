'use client'

import { Button, ButtonLink, ListRow } from '../components/controls'
import { Covered } from '../components/covered'
import { Row, Stack, Surface } from '../components/layout'
import { Name } from '../components/name'
import { Masked } from '../components/ui'
import { plural } from '../lib/bytes'
import { placeShareUrl } from '../lib/message_links'
import { personCalled } from '../lib/names'
import { replaceSpoilers } from '../lib/spoilers'
import type { WidgetConnection } from '../lib/widget_connection'
import type { WidgetRoom } from '../lib/widgets'

// Build a new app link from the authorized place. None of the widget's own URL,
// including the private read key in its fragment, belongs in the destination.
export function forumAppPath(room: WidgetRoom, peer: string | null, post?: string) {
  if (room.room_channel != null) {
    if (!peer || !/^[\w-]+$/.test(peer) || (post && !/^[\w-]+$/.test(post))) return null
    return placeShareUrl('', {
      kind: 'peer',
      room: peer,
      ch: room.room_channel,
      event: post ?? null,
      ...(post ? { thread: true as const } : {}),
    })
  }
  const place = { kind: 'channel' as const, server: room.server, channelId: room.channel_id }
  if (post && (!/^[1-9]\d*$/.test(post) || !Number.isSafeInteger(Number(post)))) return null
  return placeShareUrl('', post ? { kind: 'thread', place, root: Number(post) } : place)
}

const preview = (text: string) => (
  <Covered what="preview">
    <Masked text={replaceSpoilers(text, () => '[spoiler]')} />
  </Covered>
)

export function WidgetForum({
  client,
  room,
}: {
  client: Pick<WidgetConnection, 'forum' | 'forumPosition' | 'browseForum'>
  room: WidgetRoom
}) {
  const page = client.forum
  const { post, cursor } = client.forumPosition
  if (!page) return <p role="status">Loading forum…</p>
  const href = forumAppPath(room, page.room, post)
  return (
    <Surface
      as="section"
      aria-label="Forum"
      tone="plain"
      radius="none"
      pad="md"
      gap="sm"
      place="min-h-0 flex-1 overflow-y-auto"
    >
      <Row gap="xs" wrap justify="between">
        {post ? (
          <Button onClick={() => void client.browseForum('list')}>All posts</Button>
        ) : (
          <h2 className="font-medium">Latest activity</h2>
        )}
        {href && (
          <ButtonLink href={href} target="_blank" rel="noopener noreferrer">
            Open in app
          </ButtonLink>
        )}
      </Row>
      {!page.posts.length && (
        <p role="status">{post ? 'This post is unavailable.' : 'No posts yet.'}</p>
      )}
      {post ? (
        <Stack gap="sm">
          {page.posts[0] && (
            <h2 className="break-words font-medium">{preview(page.posts[0].title)}</h2>
          )}
          {page.messages.map(m => (
            <Surface as="article" tone="low" pad="sm" gap="xs" key={m.id}>
              <Row gap="xs" wrap align="baseline" lineGap="3xs">
                <Name of={personCalled(m.author)} fit look="truncate" place="max-w-full" />
                <span className="text-xs text-on-surface-variant">
                  {new Date(m.created_at * 1000).toLocaleString()}
                </span>
              </Row>
              <p dir="auto" className="whitespace-pre-wrap break-words text-sm">
                {m.content ? preview(m.content) : 'Open in app to view this attachment.'}
              </p>
            </Surface>
          ))}
        </Stack>
      ) : (
        page.posts.map(p => (
          <ListRow
            key={p.id}
            wrap
            variant="card"
            label={preview(p.title || '(Untitled post)')}
            description={
              <Row as="span" gap="xs" wrap align="baseline" lineGap="3xs">
                <Name of={personCalled(p.author)} fit look="truncate" place="max-w-full" />
                <span>
                  {plural(p.reply_count, 'reply', 'replies')} ·{' '}
                  {new Date(p.last_activity_at * 1000).toLocaleDateString()}
                </span>
              </Row>
            }
            onClick={() => void client.browseForum({ post: p.id })}
          />
        ))
      )}
      <Row wrap gap="sm" look="empty:hidden">
        {(post || cursor) && <Button onClick={() => void client.browseForum('back')}>Back</Button>}
        {page.next_cursor && (
          <Button onClick={() => void client.browseForum({ post, cursor: page.next_cursor! })}>
            {post ? 'More replies' : 'Older posts'}
          </Button>
        )}
      </Row>
    </Surface>
  )
}
