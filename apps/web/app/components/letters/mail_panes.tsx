'use client'

import type { ReactNode } from 'react'
import { MailOpen } from 'lucide-react'
import { dragScope } from '../drag'
import { Row, Stack, Surface } from '../layout'

interface Panes {
  expanded: boolean
  rail: ReactNode
  compact: ReactNode
  toolbar: ReactNode
  list: ReactNode
  reader?: ReactNode
  section?: ReactNode
  editor?: ReactNode
}

// Measure the mailbox, since the surrounding app may have its own open
// sidebars. The list stays mounted while a phone shows an open conversation.
// Container breakpoints are in rem, so a larger type scale drops columns too.
export function MailPanes({
  expanded,
  rail,
  compact,
  toolbar,
  list,
  reader,
  section,
  editor,
}: Panes) {
  const inList = !reader && !section
  return (
    <Stack
      ref={dragScope}
      gap="none"
      look="@container-size/letters"
      place="min-h-0 min-w-0 max-w-full flex-1"
    >
      <Row gap="none" align="stretch" place={editor ? 'hidden' : 'min-h-0 min-w-0 flex-1'}>
        {expanded && (
          <Surface
            tone="lowest"
            radius="none"
            pad="none"
            place="hidden min-h-0 w-52 shrink-0 overflow-y-auto overscroll-contain"
            look="@5xl/letters:flex @7xl/letters:w-60 border-e border-outline-variant"
            data-letter-pane="folders"
          >
            {rail}
          </Surface>
        )}
        <Stack
          gap="none"
          as="section"
          aria-label="Mailbox"
          data-letter-pane="list"
          place={
            inList
              ? 'min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain'
              : 'hidden min-h-0 min-w-0 overflow-y-auto overscroll-contain'
          }
          look={
            expanded && !section
              ? '@2xl/letters:flex @2xl/letters:flex-none @2xl/letters:w-72 @4xl/letters:w-80 @6xl/letters:w-96 @2xl/letters:border-e border-outline-variant @5xl/letters:bg-surface-container-low'
              : ''
          }
        >
          <Stack
            gap="none"
            place="min-w-0 max-w-full shrink-0"
            look={expanded ? '@5xl/letters:hidden' : ''}
          >
            {compact}
          </Stack>
          {toolbar}
          <Stack gap="xs" place="max-w-full shrink-0">
            {list}
          </Stack>
        </Stack>
        {section ? (
          <Stack
            gap="none"
            as="section"
            aria-label="Mailbox tools"
            data-letter-pane="section"
            place="min-h-0 min-w-0 flex-1"
            look="bg-surface"
          >
            <Stack gap="none" place="min-h-0 min-w-0 flex-1 mx-auto w-full max-w-4xl">
              {section}
            </Stack>
          </Stack>
        ) : reader ? (
          <Stack
            gap="none"
            as="section"
            aria-label="Open letter"
            data-letter-pane="reader"
            place="min-h-0 min-w-0 flex-1"
            look="@container/reader bg-surface"
          >
            {reader}
          </Stack>
        ) : (
          expanded && (
            <Surface
              as="section"
              aria-label="Reading pane"
              data-letter-pane="empty"
              tone="plain"
              radius="none"
              pad="lg"
              gap="sm"
              align="center"
              justify="center"
              place="hidden min-h-0 min-w-0 flex-1"
              look="@2xl/letters:flex bg-surface text-center"
            >
              <MailOpen aria-hidden size={32} className="shrink-0 text-on-surface-variant" />
              <p className="text-lg font-medium">Select a letter to read</p>
              <p className="text-sm text-on-surface-variant">
                Open a conversation from the list to read and reply.
              </p>
            </Surface>
          )
        )}
      </Row>
      {editor && (
        <Stack
          gap="none"
          data-letter-pane="editor"
          look="bg-surface"
          place="min-h-0 min-w-0 flex-1"
        >
          <Stack gap="none" place="min-h-0 min-w-0 flex-1 mx-auto w-full max-w-4xl">
            {editor}
          </Stack>
        </Stack>
      )}
    </Stack>
  )
}
