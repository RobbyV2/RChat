'use client'

import { useState } from 'react'
import type { AppRecord } from '../../lib/apps/installed'
import type { RemoteSession } from '../../lib/apps/remote'
import { docKind } from '../../lib/apps/remote_protocol'
import { documentValue, sameDocument, type LiveValue } from '../../lib/apps/structured'
import { Button, Select } from '../controls'
import { Row, Stack } from '../layout'
import { FieldError, Masked, Note } from '../ui'
import { OfficeText } from './office_text'
import { StructuredDocument, StructuredChanges } from './structured'
import { useRemoteAction } from './remote_actions'

interface Snapshot {
  kind: string
  version: number
  field: string
  value: LiveValue
  base: string | null
}

export function RemoteDocument({
  remote,
  row,
  reload,
}: {
  remote: RemoteSession
  row: AppRecord
  reload: () => void
}) {
  const [field, choose] = useState('')
  const [original, setOriginal] = useState<Snapshot>()
  const [draft, edit] = useState<LiveValue>()
  const [review, confirm] = useState(false)
  const { send, error, busy, fail } = useRemoteAction()
  const fields = Object.keys(row.values).filter(key => !!docKind(row.values[key]))
  if (!fields.length) return null
  const open = () =>
    send(
      async stop => {
        const next = await remote.document(row.id, field, stop)
        const kind = docKind(next.value)
        const value = kind && documentValue(kind, next.value)
        if (!kind || value === null || next.version !== row.version)
          throw new Error('The record changed. Refresh the collection before opening the document.')
        return { kind, field, value, base: next.base, version: next.version }
      },
      snapshot => {
        setOriginal(snapshot)
        edit(snapshot.value)
      }
    )
  const close = () => {
    setOriginal(undefined)
    edit(undefined)
    confirm(false)
    fail(null)
  }
  if (!original || draft === undefined)
    return (
      <Stack gap="xs">
        <Note>Only open a field the owner has identified as a document.</Note>
        <Row gap="xs" wrap>
          <Select
            label="Document field"
            value={field}
            disabled={busy}
            onChange={e => {
              choose(e.currentTarget.value)
              fail(null)
            }}
          >
            <option value="">Choose a field</option>
            {fields.map(key => (
              <option key={key} value={key}>
                {key}
              </option>
            ))}
          </Select>
          <Button disabled={!field} busy={busy} onClick={open}>
            Open remote document
          </Button>
        </Row>
        <FieldError message={error} />
      </Stack>
    )
  const stale = original.version !== row.version
  const changed = !sameDocument(draft, original.value)
  const save = () =>
    send(
      async stop => {
        const next = await remote.edit(
          row.id,
          original.field,
          original.kind,
          original.version,
          draft,
          original.base,
          stop
        )
        const value = documentValue(original.kind, next.value)
        if (next.version <= original.version || value === null)
          throw new Error('Could not verify the saved document. Refresh the collection.')
        return { ...original, value, version: next.version, base: next.base }
      },
      () => {
        close()
        reload()
      }
    )
  return (
    <Stack gap="sm" place="min-w-0">
      <strong>
        Document · <Masked text={field} /> · Version {original.version}
      </strong>
      {stale && (
        <p role="alert">
          This record changed. Your draft is still here. Reopen the document before saving.
        </p>
      )}
      {review && typeof draft !== 'string' && typeof original.value !== 'string' && (
        <StructuredChanges mine={draft} saved={original.value} />
      )}
      <Stack as="fieldset" gap="xs" disabled={busy} place="min-w-0">
        {typeof draft === 'string' ? (
          <OfficeText text={draft} markdown={false} onChange={review ? undefined : edit} />
        ) : (
          <StructuredDocument value={draft} onChange={review ? undefined : edit} />
        )}
      </Stack>
      {review && (
        <Note>
          Send the edited document to the other instance. It can combine separate edits with the
          current version.
        </Note>
      )}
      <Row gap="xs" wrap>
        <Button disabled={busy} onClick={review ? () => confirm(false) : close}>
          {review ? 'Back' : changed ? 'Discard draft' : 'Close document'}
        </Button>
        <Button
          disabled={stale || !changed}
          busy={busy}
          variant="filled"
          onClick={review ? save : () => confirm(true)}
        >
          {review ? 'Save remote document' : 'Review document'}
        </Button>
      </Row>
      <FieldError message={error} />
    </Stack>
  )
}
