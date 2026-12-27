'use client'

import { useState } from 'react'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { recordViewer } from '../../lib/apps/record_tools'
import type { AppClient, AppRecord, InstalledApp, WorkspaceAction } from '../../lib/apps/installed'
import { recordPatch } from '../../lib/apps/records_form'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { useConfirmation } from '../sso/use_confirmation'
import { Masked } from '../ui'
import { RecordInputs, useRecordDraft } from './records_fields'

interface Props {
  app: InstalledApp
  record?: AppRecord
  client: AppClient
  refresh?: () => void
}

type Review = { args: Record<string, unknown>; result: unknown; writes: number }

function Invoke({ app, client, record, refresh, action }: Props & { action: WorkspaceAction }) {
  const owner = useAccount()
  const session = owner.lifetime.sessionMark()
  const current = useConfirmation()
  const form = useRecordDraft()
  const [review, preview] = useState<Review>()
  const [receipt, done] = useState<{ result: unknown }>()
  const { busy, run, error, fail } = useAction()
  const invoke = (confirm: boolean) =>
    void run(async () => {
      if (
        session.aborted ||
        !current() ||
        !recordViewer(owner.store.getState(), app, owner.time.now())
      )
        return
      const { values, errors } = recordPatch(action.args, form.draft)
      form.setErrors(errors)
      if (Object.keys(errors).length) return
      if (confirm && !review) return
      const args = review?.args ?? values
      const reply = await sendTo(
        owner,
        ask.call(ops.app_action, {
          path: { app: app.id, name: action.name },
          body: {
            args,
            revision: app.revision,
            record: record?.id,
            version: record?.version,
            confirmed: confirm,
            dry_run: !confirm,
          },
          signal: session,
        })
      )
      if (
        session.aborted ||
        !current() ||
        !recordViewer(owner.store.getState(), app, owner.time.now())
      )
        return
      if (reply.revision !== app.revision || reply.confirmed !== confirm)
        throw new Error('Reload this app before running the action.')
      if (!confirm) return preview({ args, result: reply.result, writes: reply.writes })
      done({ result: reply.result })
      preview(undefined)
      form.reset()
      refresh?.()
    })
  return (
    <Surface pad="sm" gap="sm" border>
      <h4 className="font-medium">
        <Masked text={action.label} />
      </h4>
      {review ? (
        <Stack gap="sm">
          <p>Proposed changes to records · {review.writes}</p>
          <pre className="overflow-auto whitespace-pre-wrap wrap-anywhere">
            <Masked text={JSON.stringify(review.result, null, 2)} />
          </pre>
          <Row wrap gap="sm">
            <Button
              disabled={busy}
              onClick={() => {
                preview(undefined)
                fail(null)
              }}
            >
              Back
            </Button>
            <Button
              variant={action.mutate?.includes('delete') ? 'filled-danger' : 'filled'}
              disabled={busy}
              onClick={() => invoke(true)}
            >
              Run as me
            </Button>
          </Row>
        </Stack>
      ) : (
        <>
          <Stack as="fieldset" gap="sm" disabled={busy} place="min-w-0">
            <RecordInputs
              fields={action.args}
              context={{ app, client }}
              form={form}
              onChange={() => {
                fail(null)
                done(undefined)
              }}
            />
          </Stack>
          <Button place="self-start" disabled={busy} onClick={() => invoke(false)}>
            Preview action
          </Button>
        </>
      )}
      {receipt && (
        <p role="status">
          Action complete. <Masked text={JSON.stringify(receipt.result)} />
        </p>
      )}
      {error && (
        <p role="alert" className="text-sm text-error">
          <Masked text={error} />
        </p>
      )}
    </Surface>
  )
}

export function AppActions(props: Props) {
  const [expanded, expand] = useState(false)
  const { app, record } = props
  if (app.dm != null || app.state !== 'on') return null
  const actions = app.definition.actions?.filter(
    action =>
      !action.on?.length &&
      (record
        ? action.scope === 'record' && action.collection === record.collection
        : action.scope === 'app')
  )
  if (!actions?.length) return null
  return (
    <Stack gap="sm">
      <Button
        size="md"
        place="self-start"
        aria-expanded={expanded}
        onClick={() => expand(!expanded)}
      >
        {expanded ? 'Hide actions' : record ? 'Record actions' : 'App actions'}
      </Button>
      {expanded && (
        <>
          <p>
            Actions run on the server with your access. Each preview checks the proposed writes
            without saving them.
          </p>
          {actions.map(action => (
            <Invoke
              key={JSON.stringify([app.id, app.revision, record?.id, record?.version, action.name])}
              {...props}
              action={action}
            />
          ))}
        </>
      )}
    </Stack>
  )
}
