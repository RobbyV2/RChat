'use client'

import { useLayoutEffect, useState, type ReactNode } from 'react'
import type { AppRecord, InstalledApp } from '../../lib/apps/installed'
import { grantChoices, recordTools, recordViewer, type MarkKind } from '../../lib/apps/record_tools'
import { useAccount, useStore } from '../../lib/client/react'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Loaded } from '../loaded'
import { RecordError } from './records_fields'
import { RecordGrants } from './record_tools_grants'
import { RecordReplies } from './record_tools_replies'
import { useRecordTool, type ToolContext } from './record_tools_shared'

function Mark({ context, kind }: { context: ToolContext; kind: MarkKind }) {
  const [cursor, setCursor] = useState<string>()
  const { load, busy, change, error } = useRecordTool(
    context,
    signal => context.tools.mark(kind, cursor, signal),
    [kind, cursor]
  )
  const star = kind === 'star'
  return (
    <Stack gap="xs">
      <Loaded load={load} what={star ? 'your stars' : 'your read marks'}>
        {state =>
          state.cursor ? (
            <Button size="md" onClick={() => setCursor(state.cursor)}>
              {star ? 'Check more starred records' : 'Check more read records'}
            </Button>
          ) : (
            <Button
              size="md"
              variant={state.marked ? 'tonal' : 'text'}
              busy={busy}
              onClick={() =>
                change(
                  signal => context.tools.setMark(kind, !state.marked, signal),
                  () => setCursor(undefined)
                )
              }
            >
              {star
                ? state.marked
                  ? 'Remove star'
                  : 'Star record'
                : state.marked
                  ? 'Mark as unread'
                  : 'Mark as read'}
            </Button>
          )
        }
      </Loaded>
      {cursor && load.status === 'failed' && (
        <Button size="md" onClick={() => setCursor(undefined)}>
          Start again
        </Button>
      )}
      <RecordError error={error} app={context.app} />
    </Stack>
  )
}

function Disclosure({ label, children }: { label: string; children: ReactNode }) {
  const [open, setOpen] = useState(false)
  return (
    <Stack gap="sm" as="section" aria-label={label} place="min-w-0">
      <Button
        size="md"
        variant="tonal"
        place="self-start"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        {open ? 'Hide' : 'Show'} {label}
      </Button>
      {open && children}
    </Stack>
  )
}

type Props = { app: InstalledApp; record: AppRecord }

function RecordSections({ app, record }: Props) {
  const account = useAccount()
  const [tools] = useState(() => recordTools(account, app, record))
  const [gone, setGone] = useState(false)
  useLayoutEffect(() => {
    const end = () => setGone(true)
    tools.session.addEventListener('abort', end)
    return () => tools.session.removeEventListener('abort', end)
  }, [tools])
  if (gone || tools.session.aborted || !tools.viewer) return null
  const collection = app.definition.collections.find(c => c.name === record.collection)
  if (!collection) return null
  const context = { app, record, tools, withdraw: () => setGone(true) }
  return (
    <Stack gap="sm" divided>
      <Disclosure label="private marks">
        <p className="text-sm text-on-surface-variant">Only you can see these marks.</p>
        <Row gap="sm" wrap>
          <Mark context={context} kind="star" />
          <Mark context={context} kind="read" />
        </Row>
      </Disclosure>
      {collection.thread?.reply && (
        <Disclosure label="replies">
          <RecordReplies context={context} />
        </Disclosure>
      )}
      {!!grantChoices(app).length && (
        <Disclosure label="record access">
          <RecordGrants context={context} />
        </Disclosure>
      )}
    </Stack>
  )
}

export function RecordTools({ app, record }: Props) {
  const account = useAccount()
  const viewer = useStore(s => recordViewer(s, app, account.time.now()))
  if (!viewer || !record.id || record.version < 1) return null
  return (
    <RecordSections
      key={JSON.stringify([
        account.renderKey,
        viewer,
        app.server,
        app.dm,
        app.id,
        app.revision,
        app.can_manage,
        record.collection,
        record.id,
        record.version,
        record.author,
      ])}
      app={app}
      record={record}
    />
  )
}
