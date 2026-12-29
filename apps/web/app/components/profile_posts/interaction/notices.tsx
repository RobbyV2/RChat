'use client'

import { useId, useMemo, useRef, useState } from 'react'
import {
  ArrowUp,
  Check,
  CheckCheck,
  Heart,
  MessageCircle,
  AtSign,
  Repeat2,
  UserPlus,
  ChartColumn,
  RefreshCw,
} from 'lucide-react'
import type { ProfilePostNotice } from '../../../lib/api/gen'
import { useAccount } from '../../../lib/client/react'
import { personName } from '../../../lib/names'
import { shownUser } from '../../../lib/people'
import { useLive } from '../../../lib/place/react'
import type { PostSource } from '../../../lib/profile_posts/model'
import { markNoticesRead, readNotices, type NoticePage } from '../../../lib/profile_posts/notices'
import { feedReaders, type FeedReader } from '../../../lib/profile_posts/readers'
import { socialAccess } from '../../../lib/profile_posts/social_access'
import { available } from '../../../lib/profile_posts/timeline'
import { Button, LinkButton } from '../../controls'
import { Row, Stack } from '../../layout'
import { Loaded, useAction, useRefreshOn, useSource } from '../../loaded'
import { Name } from '../../name'
import { MessageTime } from '../../timestamp'
import { FieldError } from '../../ui'
import { UserAvatar } from '../../user_avatar'
import { openAs } from '../identities'
import { PostList } from '../list'
import type { OpenPerson } from '../people'

const activity = {
  reply: [MessageCircle, 'replied to your post'],
  favourite: [Heart, 'favourited your post'],
  boost: [Repeat2, 'boosted your post'],
  mention: [AtSign, 'mentioned you'],
  follow: [UserPlus, 'followed you'],
  poll_closed: [ChartColumn, 'has closed'],
} as const

export function NoticeRow({
  item,
  source,
  open,
  mark,
  busy,
}: {
  item: ProfilePostNotice
  source: PostSource
  open: OpenPerson
  mark: () => void
  busy: boolean
}) {
  const [expanded, expand] = useState(false)
  const description = useId()
  const [Icon, action] = activity[item.kind]
  const { actor, post_author, post_id } = item
  const own = actor.username === source.viewer
  const person = shownUser(actor, null)
  return (
    <Stack as="li" gap="xs" place="min-w-0">
      <Row gap="xs" wrap justify="between">
        <Row gap="xs" place="min-w-0 max-w-full" wrap id={description}>
          <Icon aria-hidden="true" className="size-4 shrink-0 text-primary" />
          {item.kind === 'poll_closed' && <span>{own ? 'Your poll' : 'The poll by'}</span>}
          {(!own || item.kind !== 'poll_closed') && (
            <LinkButton
              tone="strong"
              place="min-w-0 max-w-full"
              onClick={e => open({ author: actor.username, user: actor }, e.currentTarget)}
            >
              <Row as="span" gap="xs" place="min-w-0">
                <span aria-hidden="true" className="shrink-0">
                  <UserAvatar person={person} size={28} covered />
                </span>
                <Name of={personName(person)} withUsername fit="line" />
              </Row>
            </LinkButton>
          )}
          <span className="wrap-anywhere">{action}</span>
        </Row>
        <MessageTime
          ts={item.created_at}
          className="text-xs wrap-anywhere text-on-surface-variant"
        />
      </Row>
      <Row gap="xs" wrap>
        {!item.read && <span className="text-sm font-medium text-primary">Unread</span>}
        {post_author && post_id && (
          <Button
            aria-expanded={expanded}
            aria-describedby={description}
            onClick={() => expand(value => !value)}
          >
            {expanded ? 'Hide post' : item.kind === 'reply' ? 'View reply' : 'View post'}
          </Button>
        )}
        <Button
          icon={Check}
          tabIndex={item.read ? -1 : undefined}
          aria-describedby={description}
          aria-disabled={item.read || busy}
          onClick={() => {
            if (!item.read && !busy) mark()
          }}
        >
          {item.read ? 'Read' : 'Mark read'}
        </Button>
      </Row>
      {expanded && post_author && post_id && (
        <PostList source={source} view={{ author: post_author, id: String(post_id) }} open={open} />
      )}
    </Stack>
  )
}

function Alerts({ reader, close }: { reader: FeedReader; close: () => void }) {
  const [history, move] = useState<number[]>([])
  const before = history.at(-1) ?? null
  const revision = useLive(reader.source.revision)
  const [load, request] = useSource(
    signal => readNotices(reader, before, signal),
    [reader, before, revision],
    { everyMs: 60_000 }
  )
  useRefreshOn(request, { front: true })
  const action = useAction()
  const title = useRef<HTMLHeadingElement>(null)
  const label = useId()
  const navigate = (pages: number[]) => {
    action.fail(null)
    move(pages)
    title.current?.focus()
  }
  const mark = (page: NoticePage, only?: number) => {
    void action.run(async () => {
      const ids = await markNoticesRead(reader, page, only)
      if (!ids.length) return
      request.change(
        current =>
          current && {
            ...current,
            items: current.items.map(item =>
              ids.includes(item.id) ? { ...item, read: true } : item
            ),
          }
      )
      request.refresh()
    })
  }
  return (
    <Stack as="section" gap="md" aria-labelledby={label} place="min-w-0">
      <Row gap="xs" justify="between" wrap>
        <h2 id={label} ref={title} tabIndex={-1} className="font-medium">
          Post notifications
        </h2>
        <Button
          icon={before === null ? RefreshCw : ArrowUp}
          onClick={() => (before === null ? request.retry() : navigate([]))}
        >
          {before === null ? 'Refresh' : 'Back to latest'}
        </Button>
      </Row>
      <FieldError message={action.error} />
      <Loaded load={load} what="post notifications">
        {page => {
          if (!page || page.owner !== reader.key)
            return <p role="status">Post notifications are unavailable.</p>
          const unread = page.items.filter(item => !item.read).length
          return (
            <>
              <Row gap="xs" justify="between" wrap>
                <span role="status" className="text-sm text-on-surface-variant">
                  {page.items.length
                    ? `${unread} unread on this page`
                    : before
                      ? 'No more notifications.'
                      : 'No notifications yet.'}
                </span>
                {page.items.length > 0 && (
                  <Button
                    variant="tonal"
                    icon={CheckCheck}
                    busy={action.busy ? 'keep-focus' : false}
                    aria-disabled={!unread}
                    onClick={() => {
                      if (unread) mark(page)
                    }}
                  >
                    Mark page read
                  </Button>
                )}
              </Row>
              {page.items.length > 0 && (
                <Stack as="ol" gap="md" aria-label="Social activity" divided>
                  {page.items.map(item => (
                    <NoticeRow
                      key={item.id}
                      item={item}
                      source={reader.source}
                      open={openAs(reader, close)}
                      busy={action.busy}
                      mark={() => mark(page, item.id)}
                    />
                  ))}
                </Stack>
              )}
              {(before || page.next) && (
                <Row as="nav" gap="sm" justify="between" aria-label="Notification pages" wrap>
                  {before && (
                    <Button onClick={() => navigate(history.slice(0, -1))}>
                      Newer notifications
                    </Button>
                  )}
                  {page.next && (
                    <Button place="ml-auto" onClick={() => navigate([...history, page.next!])}>
                      Older notifications
                    </Button>
                  )}
                </Row>
              )}
            </>
          )
        }}
      </Loaded>
    </Stack>
  )
}

// The feed may display another account on the same site. Reuse its exact
// session checks for requests, profile navigation and late responses.
export function SocialNotices({ source, close }: { source: PostSource; close: () => void }) {
  const account = useAccount()
  const readers = useLive(useMemo(() => feedReaders([account], socialAccess), [account]))
  const reader = useMemo(() => {
    if (source.kind !== 'hosted') return null
    const match = readers.find(
      r => !r.app && r.source.viewer === source.viewer && r.source.revision === source.revision
    )
    return match && { ...match, source }
  }, [readers, source])
  if (!reader || !available(reader, 'alerts')) return null
  return <Alerts key={JSON.stringify([reader.key, source.server])} reader={reader} close={close} />
}
