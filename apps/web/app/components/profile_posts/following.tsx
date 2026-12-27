'use client'

import { useId, useMemo, useRef, useState } from 'react'
import { ArrowDown, ArrowUp, RefreshCw, UsersRound } from 'lucide-react'
import { useLive } from '../../lib/place/react'
import { readFeed, type FeedCursor, type FeedPage } from '../../lib/profile_posts/feed'
import { feedRevision, type FeedReader } from '../../lib/profile_posts/readers'
import { available } from '../../lib/profile_posts/timeline'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Loaded, useRefreshOn, useSource } from '../loaded'
import { ReaderName, Scope, openAs } from './identities'
import { PostCard } from './post'

const canRead = (reader: FeedReader) => available(reader, 'following')

export function Following({
  readers,
  close,
  people,
}: {
  readers: FeedReader[]
  close: () => void
  people: () => void
}) {
  const heading = useRef<HTMLHeadingElement>(null)
  const [history, move] = useState<FeedCursor[]>([])
  const before = history.at(-1) ?? null
  const revision = useLive(useMemo(() => feedRevision(readers), [readers]))
  const [load, source] = useSource(
    signal => readFeed(readers, before, signal),
    [readers, before, revision],
    { everyMs: 60_000 }
  )
  useRefreshOn(source, { front: true })

  if (!readers.some(canRead)) return <p role="status">Following is unavailable.</p>

  // The paging buttons go away during loading. Keep focus at the start of
  // the requested page without moving it on background refreshes.
  const turn = (next: FeedCursor[]) => {
    heading.current?.focus()
    move(next)
  }
  return (
    <Stack as="section" aria-label="Following" gap="md">
      <Row gap="xs" justify="between" wrap>
        <h2 ref={heading} tabIndex={-1} className="text-sm font-medium wrap-anywhere">
          Newest first{before && ` · Page ${history.length + 1}`}
        </h2>
        <Row gap="xs" wrap>
          <Button icon={UsersRound} place="max-w-full" onClick={people}>
            Manage following
          </Button>
          {before ? (
            <Button icon={ArrowUp} place="max-w-full" onClick={() => turn([])}>
              Back to latest
            </Button>
          ) : (
            <Button
              icon={RefreshCw}
              place="max-w-full"
              busy={load.status === 'loading' ? 'keep-focus' : false}
              onClick={source.retry}
            >
              Refresh
            </Button>
          )}
        </Row>
      </Row>
      {readers.some(reader => reader.app && reader.current()) && (
        <p className="text-xs text-on-surface-variant">
          P2P posts are available while contacts are connected.
        </p>
      )}
      <Loaded load={load} what="posts from people you follow">
        {page => (
          <>
            <FollowingPage
              page={page}
              readers={readers}
              close={close}
              older={!!before}
              refresh={source.refresh}
            />
            {(before || page.next) && (
              <Row as="nav" aria-label="Following pages" gap="sm" justify="between" wrap>
                {before && (
                  <Button
                    icon={ArrowUp}
                    place="max-w-full"
                    onClick={() => turn(history.slice(0, -1))}
                  >
                    Newer posts
                  </Button>
                )}
                {page.next && (
                  <Button
                    icon={ArrowDown}
                    variant="tonal"
                    place="ml-auto max-w-full"
                    onClick={() => turn([...history, page.next!])}
                  >
                    Older posts
                  </Button>
                )}
              </Row>
            )}
          </>
        )}
      </Loaded>
    </Stack>
  )
}

export function FollowingPage({
  page,
  readers,
  close,
  older,
  refresh,
}: {
  page: FeedPage
  readers: FeedReader[]
  close: () => void
  older: boolean
  refresh: () => void
}) {
  // Recheck at display time too. A previously permitted result can outlive
  // a block or a change of session, even for the same username and host.
  const origin = useId()
  const active = new Set(readers.filter(canRead))
  const failed = page.failed.filter(reader => active.has(reader))
  const items = page.items.filter(
    ({ reader, post }) => active.has(reader) && reader.visible(post.author)
  )
  if (!items.length && !failed.length)
    return (
      <Stack gap="xs" role="status" text="sm">
        {older || page.next ? (
          <p>No visible posts on this page.</p>
        ) : (
          <>
            <p className="font-medium">No posts yet</p>
            <p className="text-on-surface-variant">
              Follow people from their profiles to see their posts here.
            </p>
          </>
        )}
      </Stack>
    )

  return (
    <>
      {failed.length > 0 && (
        <Row gap="sm" text="sm" wrap>
          <Stack gap="xs" role="status">
            {failed.map(reader => (
              <Scope key={reader.key} reader={reader}>
                <Row gap="xs" wrap>
                  Couldn’t load posts for <ReaderName reader={reader} />
                </Row>
              </Scope>
            ))}
          </Stack>
          <Button place="max-w-full" onClick={refresh}>
            Retry
          </Button>
        </Row>
      )}
      {items.map(({ reader, post }, index) => {
        const label = readers.length > 1 ? `${origin}-${index}` : undefined
        return (
          <Scope key={JSON.stringify([reader.key, post.author, post.id])} reader={reader}>
            <Stack gap="xs" role={label ? 'group' : undefined} aria-labelledby={label}>
              {label && (
                <Row id={label} gap="xs" text="xs" ink="muted" wrap>
                  Seen as <ReaderName reader={reader} />
                </Row>
              )}
              <PostCard
                source={reader.source}
                post={post}
                open={openAs(reader, close)}
                changed={refresh}
              />
            </Stack>
          </Scope>
        )
      })}
    </>
  )
}
