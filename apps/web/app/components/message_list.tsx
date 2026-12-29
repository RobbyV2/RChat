'use client'

import { Button } from './controls'
import { useCallback, useEffect, useRef, useState, type ReactNode, type RefObject } from 'react'
import { keepTabStop } from '../lib/row_focus'
import { History } from 'lucide-react'
import type { Messages, MessagesState } from '../lib/place/messages'
import { isHosted, type Place } from '../lib/place/place'
import { usePlace } from '../lib/place/react'
import { FxLayer } from './fx/fx_layer'
import { SeasonGlyph } from './fx/season_glyph'
import type { UnreadSummary } from '../lib/unread_banner'
import { Inset, Row, Stack, Surface } from './layout'
import { LightboxList, type LightboxScope } from './media_lightbox'
import { MessageListSkeleton } from './skeletons'
import { UnreadBanner } from './unread_banner'
import { EdgeSentinel, OlderLoading, PresentBar } from './viewport_height'
import { useDisplay } from '../lib/display_store'
import { createAnnouncer } from '../lib/announce'
import { time } from '../lib/platform/time'
import type { PersonName } from '../lib/names'
import { useMask } from '../lib/store'
import { useNameLabels } from './name'

// The newest row of a list, for screen readers.
export interface NewestRow {
  key: string | number
  author: PersonName
  text: string
  own: boolean
}

// Reads new messages from others to screen readers while the list is at its newest, when the
// device asks for it: the author as streamer mode and the viewer's filter show them, and the text
// through the filter.
function Announce({ newest, live }: { newest: NewestRow | null; live: boolean }) {
  const on = useDisplay(s => s.display.announce)
  const names = useNameLabels()
  const mask = useMask()
  const [line, setLine] = useState('')
  const [announcer] = useState(() => createAnnouncer(time(), setLine))
  // The newest row last seen, and whether the list was ever at its newest: what it showed then is
  // never read.
  const seen = useRef<string | number | null>(null)
  const ready = useRef(false)
  useEffect(() => () => announcer.stop(), [announcer])
  useEffect(() => {
    const key = newest?.key ?? null
    const before = seen.current
    seen.current = key
    if (!live) return
    if (!ready.current) {
      ready.current = true
      return
    }
    if (newest && key !== before && on && !newest.own)
      announcer.push(names(newest.author), mask(newest.text))
  }, [newest, on, live, names, mask, announcer])
  if (!on) return null
  return (
    <div aria-live="polite" aria-atomic="true" className="sr-only">
      {line}
    </div>
  )
}

// The message list of a conversation, whichever place it is in: the scroller with its rows, the
// unread banner, the way to older and newer pages and back to the present, and the placeholders
// while the first page loads. The rows are the caller's.
// The first and last row of a list, by their keys; null for an empty one.
export const listEnds = <K,>(rows: readonly { id: K }[]): { first: K; last: K } | null =>
  rows.length ? { first: rows[0].id, last: rows[rows.length - 1].id } : null

// What a conversation with no messages says, hosted or P2P: a title and a line under it.
export function ChatEmpty({ title, line }: { title: ReactNode; line: ReactNode }) {
  return (
    <Surface tone="plain" radius="none" pad="xl" place="grow shrink-0" look="wrap-anywhere">
      <Stack gap="2xs" align="center" justify="center" place="flex-1">
        <span className="max-w-full text-center text-2xl font-semibold text-on-surface-variant opacity-70">
          {title}
        </span>
        {line != null && (
          <span className="max-w-full text-center text-sm text-on-surface-variant opacity-70">
            {line}
          </span>
        )}
        <SeasonGlyph />
      </Stack>
    </Surface>
  )
}

// How near its end a list counts as read to the bottom.
const BOTTOM_SLACK = 32

// Whether a scrolling list shows its newest rows.
export const readToBottom = (view: HTMLElement | null) =>
  !!view && view.scrollHeight - view.scrollTop - view.clientHeight < BOTTOM_SLACK

// The viewport live effects play over, for a list that takes drafts in a place.
export function ListEffects({
  place,
  draftKey,
  atBottom,
  children,
}: {
  place: Place | null
  draftKey: string | null
  atBottom: () => boolean
  children: ReactNode
}) {
  if (!place || !draftKey) return children
  return (
    <FxLayer area="list" place={place} draftKey={draftKey} atBottom={atBottom}>
      {children}
    </FxLayer>
  )
}

export function useMessageTabStop(
  contentRef: RefObject<HTMLDivElement | null>,
  scope: string | null
) {
  // One row is the list's tab stop, whichever rows the list shows now. Keep this work off
  // unrelated renders. A direct child observer catches rows being inserted or removed, including
  // blocked runs opening and closing, without querying every row after each store update.
  useEffect(() => {
    const content = contentRef.current
    if (!content) return
    keepTabStop(content)
    if (typeof MutationObserver !== 'function') return
    let cancelFrame: (() => void) | null = null
    const reconcile = () => {
      cancelFrame = null
      keepTabStop(content)
    }
    const schedule = () => {
      if (cancelFrame !== null) return
      cancelFrame = time().frame(reconcile)
    }
    const observer = new MutationObserver(schedule)
    observer.observe(content, { childList: true })
    return () => {
      observer.disconnect()
      cancelFrame?.()
    }
  }, [contentRef, scope])
}

export function MessageList({
  list,
  state,
  listRef,
  contentRef,
  onScroll,
  loading,
  positioned,
  ends,
  banner,
  fresh,
  toBottom,
  beforePage,
  intro,
  empty,
  lightbox,
  head,
  newest = null,
  draftKey = null,
  children,
}: {
  list: Messages
  state: MessagesState
  listRef: RefObject<HTMLDivElement | null>
  contentRef: RefObject<HTMLDivElement | null>
  onScroll: () => void
  // The first page is on its way and nothing is placed yet.
  loading: boolean
  positioned: boolean
  // The first and last rows' keys; null for an empty list.
  ends: { first: string | number; last: string | number } | null
  // The unread messages, and the way to the first of them; null with none to show.
  banner: { unread: UnreadSummary; onJump: () => void } | null
  // Messages that came in below while the list was scrolled up.
  fresh: number
  toBottom: () => void
  // Runs before a page is asked for (to hold the scroll position).
  beforePage?: () => void
  intro?: ReactNode
  empty?: ReactNode
  lightbox: { rows: LightboxScope['rows']; forward: LightboxScope['forward'] }
  // Between the way to older pages and the rows.
  head?: ReactNode
  // The newest row, read to screen readers when it changes at the bottom.
  newest?: NewestRow | null
  // The key of the list's drafts: live effects play over the list that has it.
  draftKey?: string | null
  children: ReactNode
}) {
  const place = usePlace()
  const atBottom = useCallback(() => readToBottom(listRef.current), [listRef])
  const { older, newer, pagesOnSight, scope } = state
  const away = pagesOnSight && newer.more
  const onTop = () => {
    if (older.loading || !older.more || !ends) return
    beforePage?.()
    list.loadOlder()
  }
  useMessageTabStop(contentRef, scope)
  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <Announce
        key={scope ?? ''}
        newest={newest}
        live={!loading && fresh === 0 && !newer.more && !away}
      />
      {loading && scope && <MessageListSkeleton seed={scope} className="absolute inset-0" />}
      {older.loading && <OlderLoading lower={banner !== null} />}
      {banner && (
        <UnreadBanner
          unread={banner.unread}
          onJump={banner.onJump}
          onMarkRead={list.dismissUnread}
        />
      )}
      {pagesOnSight && newer.loading && <OlderLoading newer />}
      {away && !newer.loading && <PresentBar onJump={list.toPresent} />}
      {!away && positioned && fresh > 0 && <PresentBar count={fresh} onJump={toBottom} />}
      <ListEffects place={place} draftKey={draftKey} atBottom={atBottom}>
        <Inset
          ref={listRef}
          onScroll={onScroll}
          pad="xs"
          inset="ends"
          look={loading ? 'vt-doc invisible overflow-y-auto' : 'vt-doc overflow-y-auto'}
          place="flex-1"
          data-message-scroll=""
        >
          {!loading && intro}
          {!loading && empty && (
            <FxLayer
              area={!place ? 'no_view' : isHosted(place) ? 'channel_empty' : 'p2p_empty'}
              place={place}
              empty
            >
              {empty}
            </FxLayer>
          )}
          <LightboxList rows={lightbox.rows} forward={lightbox.forward}>
            <div ref={contentRef} data-message-list="">
              {/* Keep the scroll and observer anchors stable. A hidden cached
                  page can contain hundreds of rows that the refresh replaces. */}
              {!loading && (
                <>
                  {pagesOnSight
                    ? positioned &&
                      ends &&
                      older.more && (
                        <EdgeSentinel
                          key={ends.first}
                          root={listRef}
                          edge="top"
                          onVisible={onTop}
                        />
                      )
                    : older.more && (
                        <Surface pad="sm" tone="plain" radius="none" align="center">
                          <Button onClick={list.loadOlder}>Show older messages</Button>
                        </Surface>
                      )}
                  {head}
                  {children}
                  {!pagesOnSight && newer.more && (
                    <Surface data-list-newer pad="lg" tone="plain" radius="none">
                      <Row gap="sm" wrap justify="center">
                        <History size={14} className="text-on-surface-variant" />
                        <span className="text-xs text-on-surface-variant">
                          Newer messages aren&apos;t shown.
                        </span>
                        <Button onClick={list.loadNewer} disabled={newer.loading}>
                          Show newer
                        </Button>
                        <Button onClick={list.toPresent}>Jump to present</Button>
                      </Row>
                    </Surface>
                  )}
                </>
              )}
            </div>
          </LightboxList>
        </Inset>
      </ListEffects>
    </div>
  )
}

// Where the list asks for the page after its last row, as soon as that end shows.
export function NewerOnSight({
  list,
  state,
  listRef,
  positioned,
  last,
  beforePage,
}: {
  list: Messages
  state: MessagesState
  listRef: RefObject<HTMLDivElement | null>
  positioned: boolean
  last: string | number | undefined
  beforePage?: () => void
}) {
  const { newer, pagesOnSight } = state
  if (!pagesOnSight || !positioned || !newer.more || last === undefined) return null
  return (
    <EdgeSentinel
      key={`n${last}`}
      root={listRef}
      edge="bottom"
      onVisible={() => {
        if (newer.loading) return
        beforePage?.()
        list.loadNewer()
      }}
    />
  )
}
