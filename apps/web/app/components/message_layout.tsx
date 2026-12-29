import type { ReactNode } from 'react'
import { compactTimeCls, gutterCls } from './grouped_row'
import { Row } from './layout'
import { ShortTime } from './timestamp'

// A private reply shares the reader's message layout without needing a public message
// ID, a selectable author, or any of the actions available on a channel post.
interface MessageParts {
  picture: ReactNode
  byline: ReactNode
  children: ReactNode
}

export function AuthorLayout({ picture, byline, children }: MessageParts) {
  return (
    <Row gap="md" align="stretch">
      <div className={gutterCls}>{picture}</div>
      <div className="min-w-0 flex-1">
        <Row gap="sm" wrap lineGap="3xs" place="min-w-0">
          {byline}
        </Row>
        {children}
      </div>
    </Row>
  )
}

export function CompactLayout({
  ts,
  picture,
  byline,
  labelled,
  children,
  footer,
}: MessageParts & { ts: number; labelled?: boolean; footer: ReactNode }) {
  return (
    <Row gap="sm" align="start" data-compact>
      <ShortTime ts={ts} className={compactTimeCls} />
      {picture && <span className="msg-first-line flex shrink-0 items-center">{picture}</span>}
      <div className="@container/compact min-w-0 flex-1">
        <Row gap="sm" align="start" wrap lineGap="none">
          <Row
            gap="xs"
            wrap
            lineGap="3xs"
            look="msg-first-line @max-[5rem]/compact:max-w-full"
            place={labelled ? 'max-w-full' : 'max-w-1/2'}
          >
            {byline}
          </Row>
          <div className="min-w-0 grow basis-8">{children}</div>
        </Row>
        {/* The text column alone can be narrower than a single tap target at high zoom. */}
        {footer}
      </div>
    </Row>
  )
}
