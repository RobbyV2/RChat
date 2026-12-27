'use client'

import { useState } from 'react'
import { ask, ops } from '../../lib/asks'
import type { AppClient, InstalledApp } from '../../lib/apps/installed'
import { labelOf } from '../../lib/apps/records'
import { recordPatch } from '../../lib/apps/records_form'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useAction } from '../loaded'
import { useConfirmation } from '../sso/use_confirmation'
import { Masked } from '../ui'
import { Author, FieldValue, RecordInputs, useRecordDraft } from './records_fields'

interface Props {
  app: InstalledApp
  client: AppClient
}

type DeclaredSignal = NonNullable<InstalledApp['definition']['signals']>[number]

function Sender({
  app,
  client,
  signal,
  refresh,
}: Props & { signal: DeclaredSignal; refresh: () => void }) {
  const current = useConfirmation()
  const form = useRecordDraft()
  const { busy, run, error, fail } = useAction()
  const send = () =>
    void run(async () => {
      const patch = recordPatch(signal.fields, form.draft)
      form.setErrors(patch.errors)
      if (Object.keys(patch.errors).length) return
      await client.signal(app.id, signal.name, patch.values)
      if (current()) {
        form.reset()
        refresh()
      }
    })
  return (
    <Surface
      as="form"
      pad="sm"
      gap="sm"
      border
      onSubmit={event => {
        event.preventDefault()
        send()
      }}
    >
      <strong>
        <Masked text={signal.name} />
      </strong>
      <Stack as="fieldset" gap="sm" disabled={busy} place="min-w-0">
        <RecordInputs
          fields={signal.fields}
          context={{ app, client }}
          form={form}
          onChange={() => fail(null)}
        />
      </Stack>
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
      <Button size="md" type="submit" disabled={busy} place="self-start">
        Send signal
      </Button>
    </Surface>
  )
}

function Listening({ app, client }: Props) {
  const [load, source] = useAccountSource(
    signal => ask.call(ops.app_signals, { path: { app: app.id }, signal }),
    [app.id, app.revision],
    { everyMs: 2000 }
  )
  const signals = app.definition.signals ?? []
  return (
    <Stack gap="sm">
      <p className="text-sm text-on-surface-variant">
        Your name accompanies each signal. Signals expire after five seconds and delivery is best
        effort.
      </p>
      <Loaded load={load} what="live signals" empty="No recent signals.">
        {events => (
          <Stack gap="sm" as="ul" aria-live="polite">
            {events.map(event => {
              const declared = signals.find(s => s.name === event.name)
              if (!declared) return null
              return (
                <Stack as="li" gap="xs" key={event.id}>
                  <Row gap="sm" wrap>
                    <Author author={event.from} />
                    <Masked text={declared.name} />
                  </Row>
                  {declared.fields.map(
                    field =>
                      Object.hasOwn(event.values, field.name) && (
                        <Row gap="sm" wrap key={field.name}>
                          <Masked text={labelOf(field)} />
                          <FieldValue field={field} value={event.values[field.name]} />
                        </Row>
                      )
                  )}
                </Stack>
              )
            })}
          </Stack>
        )}
      </Loaded>
      {signals
        .filter(s => s.send !== 'false')
        .map(signal => (
          <Sender
            key={signal.name}
            app={app}
            client={client}
            signal={signal}
            refresh={source.refresh}
          />
        ))}
    </Stack>
  )
}

// Only ask for live signals while someone chooses to follow them.
export function AppSignals(props: Props) {
  const [open, setOpen] = useState(false)
  if (!props.app.definition.signals?.length) return null
  return (
    <Stack gap="sm">
      <Button size="md" place="self-start" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? 'Close live signals' : 'Open live signals'}
      </Button>
      {open && <Listening {...props} />}
    </Stack>
  )
}
