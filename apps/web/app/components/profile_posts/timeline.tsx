'use client'

import { useRef, useState } from 'react'
import { ArrowDown, ArrowUp, RefreshCw } from 'lucide-react'
import { useLive } from '../../lib/place/react'
import { bookmarks, favourites } from '../../lib/profile_posts/discover'
import type { FeedReader } from '../../lib/profile_posts/readers'
import {
  available,
  publicPage,
  readTimeline,
  type Timeline,
} from '../../lib/profile_posts/timeline'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Loaded, useRefreshOn, useSource } from '../loaded'
import { openAs } from './identities'
import { PostCard } from './post'

const description = {
  for_you: 'Recommended public posts',
  local: 'Public posts · Newest first',
  media: 'Photos, video and audio · Newest first',
  bookmarks: 'Bookmarked posts',
  favourites: 'Favourite posts',
}

const empty = {
  for_you: 'No recommendations yet. Check Local for recent public posts.',
  local: 'No public posts here yet.',
  media: 'No public posts with media yet.',
  bookmarks: 'Bookmark a post to find it here later.',
  favourites: 'Posts you mark as favourites will appear here.',
}

function loadPage(reader: FeedReader, mode: Timeline, before: string | null, signal: AbortSignal) {
  if (mode !== 'bookmarks' && mode !== 'favourites') return publicPage(reader, mode, before, signal)
  const load = mode === 'bookmarks' ? bookmarks : favourites
  return readTimeline(reader, mode, before, signal, (_, stop) => load(reader.account, before, stop))
}

export function TimelineView({
  reader,
  mode,
  close,
}: {
  reader: FeedReader
  mode: Timeline
  close: () => void
}) {
  const heading = useRef<HTMLHeadingElement>(null)
  const [history, move] = useState<string[]>([])
  const before = history.at(-1) ?? null
  const revision = useLive(reader.source.revision)
  const [load, source] = useSource(
    signal => loadPage(reader, mode, before, signal),
    [reader, mode, before, revision],
    { everyMs: 60_000 }
  )
  useRefreshOn(source, { front: true })
  const turn = (next: string[]) => {
    heading.current?.focus()
    move(next)
  }
  if (!available(reader, mode)) return null
  return (
    <Stack as="section" gap="sm" aria-label={description[mode]}>
      <Row gap="xs" justify="between" wrap>
        <h2 tabIndex={-1} ref={heading} className="text-sm font-medium wrap-anywhere">
          {description[mode]}
          {before && ` · Page ${history.length + 1}`}
        </h2>
        {before ? (
          <Button icon={ArrowUp} onClick={() => turn([])}>
            Back to latest
          </Button>
        ) : (
          <Button icon={RefreshCw} onClick={source.retry}>
            Refresh
          </Button>
        )}
      </Row>
      <Loaded load={load} what="posts">
        {page => (
          <>
            {page.items.length === 0 && (
              <p role="status" className="text-sm text-on-surface-variant">
                {before || page.next ? 'No visible posts on this page.' : empty[mode]}
              </p>
            )}
            {page.items.map(post =>
              reader.visible(post.author) ? (
                <PostCard
                  key={post.id}
                  post={post}
                  source={reader.source}
                  open={openAs(reader, close)}
                  changed={source.refresh}
                />
              ) : null
            )}
            {(before || page.next) && (
              <Row as="nav" aria-label="Post pages" gap="sm" justify="between" wrap>
                {before && (
                  <Button icon={ArrowUp} onClick={() => turn(history.slice(0, -1))}>
                    Newer posts
                  </Button>
                )}
                {page.next && (
                  <Button
                    icon={ArrowDown}
                    place="ml-auto"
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
