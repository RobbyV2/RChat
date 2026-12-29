'use client'

import { useState } from 'react'
import { appTemplates } from '../../lib/apps/templates'
import { draftInput, recordPatch } from '../../lib/apps/records_form'
import { p2pName } from '../../lib/names'
import type { WorkspaceApp } from '../../lib/p2p/workspace'
import {
  stages,
  votes,
  type Change,
  type WorkspaceRow,
  type Values,
} from '../../lib/p2p/workspace/model'
import { Button, TextField } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { FieldError, Masked } from '../ui'
import { RecordInputs, useRecordDraft } from './records_fields'

export interface PeerControls {
  me: string
  busy: boolean
  member: (key: string) => string
  write: (change: Change, done: () => void) => void
}

type Editor = { op: 'create'; proposal?: string } | { op: 'edit' | 'delete'; row: WorkspaceRow }

type Props = PeerControls & { app: WorkspaceApp }

function PeerForm({ app, busy, write, edit, close }: Props & { edit: Editor; close: () => void }) {
  const definition = appTemplates.find(t => t.id === app.template)!
  const fields = definition.collections[0].fields
  const original = edit.op === 'create' ? undefined : edit.row
  const proposal = edit.op === 'create' ? edit.proposal : original?.values.proposal
  const form = useRecordDraft(
    original
      ? Object.fromEntries(fields.map(f => [f.name, draftInput(f, original.values[f.name])]))
      : proposal
        ? { proposal }
        : {}
  )
  const [warning, warn] = useState<string | null>(null)
  const stale =
    original && !app.rows.some(r => r.id === original.id && r.revision === original.revision)
  const save = () => {
    if (busy || !app.writable || stale) return
    if (edit.op === 'delete') {
      write({ op: 'delete', app: app.id, id: edit.row.id, revision: edit.row.revision }, close)
      return
    }
    const old = original && {
      id: original.id,
      author: original.author,
      created_at: original.created,
      updated_at: original.updated,
      collection: definition.collections[0].name,
      version: original.version,
      values: original.values,
    }
    const patch = recordPatch(fields, form.draft, old)
    form.setErrors(patch.errors)
    if (Object.keys(patch.errors).length) return
    const values: Values = {}
    for (const [name, value] of Object.entries(patch.values)) {
      if (typeof value === 'string') values[name] = value.normalize('NFC')
      else if (typeof value === 'number' || value === null) values[name] = value
      else return warn('This field is not supported in a public workspace.')
    }
    if (!Object.keys(values).length) return warn('Change a field before saving.')
    if (original)
      write(
        { op: 'edit', app: app.id, id: original.id, revision: original.revision, values },
        close
      )
    else write({ op: 'create', app: app.id, values }, close)
  }

  const vote = app.template === 'poll'
  return (
    <Surface
      as="form"
      pad="md"
      gap="md"
      tone="high"
      autoComplete="off"
      onSubmit={event => {
        event.preventDefault()
        save()
      }}
      onKeyDown={event => {
        if (event.key !== 'Escape' || event.nativeEvent.isComposing) return
        event.stopPropagation()
        event.preventDefault()
        if (!busy) close()
      }}
    >
      {edit.op === 'delete' ? (
        <p>
          Remove your {vote ? 'vote' : 'card'} for “
          <Masked text={String(edit.row.values.proposal ?? edit.row.values.title)} />
          ”? Other devices may keep an earlier copy.
        </p>
      ) : (
        <>
          <strong>
            {original ? 'Edit' : 'New'} {vote ? 'vote' : 'card'}
          </strong>
          <p className="text-sm text-on-surface-variant">
            Members can see your identity and all fields. Only you can change this{' '}
            {vote ? 'vote' : 'card'}.
          </p>
          {proposal && (
            <strong>
              <Masked text={String(proposal)} />
            </strong>
          )}
          <Stack as="fieldset" gap="sm" place="min-w-0" disabled={busy || !!stale}>
            <RecordInputs
              context={{ app: { definition } }}
              fields={fields.filter(f => !proposal || f.name !== 'proposal')}
              form={form}
              onChange={() => warn(null)}
            />
          </Stack>
        </>
      )}
      <FieldError
        message={stale ? 'This record changed on another device. Close and reopen it.' : warning}
      />
      <Row gap="sm" wrap>
        <Button
          variant={edit.op === 'delete' ? 'filled-danger' : 'filled'}
          type="submit"
          size="md"
          busy={busy}
          disabled={!!stale}
        >
          {edit.op === 'delete'
            ? 'Confirm removal'
            : vote
              ? 'Save public vote'
              : 'Save public card'}
        </Button>
        <Button size="md" disabled={busy} onClick={close}>
          Cancel
        </Button>
      </Row>
    </Surface>
  )
}

export function PeerRecords(props: Props) {
  const { app, member, me, busy } = props
  const [editor, edit] = useState<Editor>()
  const [search, setSearch] = useState('')
  const poll = app.template === 'poll'
  if (app.writable && editor)
    return <PeerForm {...props} edit={editor} close={() => edit(undefined)} />
  const mine = (row: WorkspaceRow) =>
    row.author === me &&
    app.writable && (
      <Row gap="xs" wrap>
        <Button size="md" disabled={busy} onClick={() => edit({ op: 'edit', row })}>
          Edit {poll ? 'vote' : 'card'}
        </Button>
        <Button
          size="md"
          variant="danger"
          disabled={busy}
          onClick={() => edit({ op: 'delete', row })}
        >
          Remove {poll ? 'vote' : 'card'}
        </Button>
      </Row>
    )
  const author = (row: WorkspaceRow) => (
    <Name of={p2pName(member(row.author), row.author === me)} look="wrap-anywhere" />
  )
  const needle = search.trim().toLowerCase()
  const rows = app.rows.filter(
    r =>
      !needle ||
      (poll ? String(r.values.proposal) : [r.values.title, r.values.details].join(' '))
        .toLowerCase()
        .includes(needle)
  )
  const proposals = new Map<string, WorkspaceRow[]>()
  if (poll)
    for (const row of rows) {
      const key = String(row.values.proposal)
      const group = proposals.get(key) ?? []
      group.push(row)
      proposals.set(key, group)
    }
  return (
    <Stack gap="sm" look="wrap-anywhere">
      <Row gap="xs" wrap justify="between">
        <strong className="tabular-nums">
          {poll ? 'Poll' : 'Board'} · {app.rows.length} {poll ? 'votes' : 'cards'}
        </strong>
        {app.writable && (
          <Button size="md" variant="filled" disabled={busy} onClick={() => edit({ op: 'create' })}>
            {poll ? 'Start proposal' : 'Add card'}
          </Button>
        )}
      </Row>
      {!app.writable && (
        <p role="status" className="text-sm font-medium">
          This app is read-only for you.
        </p>
      )}
      {app.rows.length > 0 && (
        <TextField
          label={poll ? 'Filter proposals' : 'Filter cards'}
          type="search"
          value={search}
          onChange={e => setSearch(e.target.value)}
        />
      )}
      {app.rows.length === 0 ? (
        <p>{poll ? 'No votes yet.' : 'No cards yet.'}</p>
      ) : !rows.length ? (
        <p>No matches.</p>
      ) : poll ? (
        <Stack gap="sm">
          {Array.from(proposals, ([proposal, group]) => (
            <Surface key={proposal} pad="md" gap="sm" tone="high">
              <strong>
                <Masked text={proposal} />
              </strong>
              <Row wrap gap="sm" lineGap="2xs" text="sm" look="tabular-nums">
                {votes.map(vote => (
                  <span key={vote}>
                    {vote} · {group.filter(r => r.values.vote === vote).length}
                  </span>
                ))}
              </Row>
              {app.writable && !group.some(row => row.author === me) && (
                <Button
                  variant="tonal"
                  size="md"
                  disabled={busy}
                  onClick={() => edit({ op: 'create', proposal })}
                >
                  Vote
                </Button>
              )}
              <Stack as="ul" gap="xs" aria-label="Public votes">
                {group.map(row => (
                  <Row as="li" key={row.id} gap="sm" wrap>
                    <Row gap="xs" lineGap="none" align="baseline" wrap place="grow basis-40">
                      {author(row)}
                      <span className="ml-auto">{row.values.vote}</span>
                    </Row>
                    {mine(row)}
                  </Row>
                ))}
              </Stack>
            </Surface>
          ))}
        </Stack>
      ) : (
        <Grid cols="cards" align="start" gap="sm">
          {stages.map(status => (
            <Surface as="section" tone="high" key={status} pad="sm" gap="sm">
              <strong>{status}</strong>
              {rows
                .filter(row => row.values.status === status)
                .map(row => (
                  <Surface as="article" key={row.id} pad="sm" gap="xs" tone="base" border>
                    <strong>
                      <Masked text={String(row.values.title)} />
                    </strong>
                    {author(row)}
                    {!!row.values.details && (
                      <p className="whitespace-pre-wrap">
                        <Masked text={String(row.values.details)} />
                      </p>
                    )}
                    {typeof row.values.due === 'number' && (
                      <p>Due {new Date(row.values.due).toLocaleString()}</p>
                    )}
                    {mine(row)}
                  </Surface>
                ))}
            </Surface>
          ))}
        </Grid>
      )}
    </Stack>
  )
}
