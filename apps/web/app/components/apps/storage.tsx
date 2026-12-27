'use client'

import { useState } from 'react'
import type { InstalledApp, Keep } from '../../lib/apps/installed'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { recordViewer } from '../../lib/apps/record_tools'
import { Button, Select, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useAction } from '../loaded'
import { useConfirmation } from '../sso/use_confirmation'
import { Masked } from '../ui'

type Props = { app: InstalledApp; refresh: () => void }
type Review = {
  policy: Keep
  collection: string
  standing: boolean
  confirmation: string
  matched: number
  more: boolean
}

export function Storage({ app, refresh }: Props) {
  const [open, expand] = useState(false)
  return app.can_manage && app.state === 'on' ? (
    <Stack gap="sm">
      <Button size="md" place="self-start" aria-expanded={open} onClick={() => expand(!open)}>
        {open ? 'Close storage' : 'Storage and retention'}
      </Button>
      {open && <Usage key={app.revision} app={app} refresh={refresh} />}
    </Stack>
  ) : null
}

function Usage({ app, refresh }: Props) {
  const account = useAccount()
  const signal = account.lifetime.sessionMark()
  const current = useConfirmation()
  const path = { app: app.id }
  const [load, source] = useAccountSource(
    stop => ask.call(ops.app_usage, { path, signal: stop }),
    [app.id, app.revision]
  )
  const { busy, run, error, fail } = useAction()
  const [selected, select] = useState(app.definition.collections[0]?.name)
  const [mode, choose] = useState('all')
  const [number, setNumber] = useState('30')
  const [field, setField] = useState('')
  const [pending, setPending] = useState<Review>()
  const [notice, setNotice] = useState('')
  const collection = app.definition.collections.find(c => c.name === selected)
  const fields =
    collection?.fields.filter(
      f =>
        f.type === 'bool' &&
        collection.see === 'true' &&
        !collection.see_fields?.some(m => m.fields === '*' || m.fields.includes(f.name))
    ) ?? []
  const send = (standing: boolean) =>
    void run(async () => {
      if (
        !collection ||
        !current() ||
        signal.aborted ||
        !recordViewer(account.store.getState(), app, account.time.now())
      )
        return
      const n = Number(number)
      if (mode !== 'all' && (!Number.isSafeInteger(n) || n < 1))
        throw new Error('Enter a positive whole number.')
      const policy: Keep =
        pending?.policy ??
        (mode === 'newest'
          ? { keep: 'newest', n }
          : mode === 'for'
            ? { keep: 'for', days: n }
            : mode === 'until_done'
              ? { keep: 'until_done', field: field || fields[0].name, after_days: n }
              : { keep: 'all' })
      const body = {
        revision: app.revision,
        collection: selected,
        prune: { ...policy },
        dry_run: !pending,
        confirmation: pending?.confirmation,
      }
      setNotice('')
      const result = await sendTo(
        account,
        standing
          ? ask.call(ops.app_retention, { path, body, signal })
          : ask.call(ops.app_shrink, { path, body, signal })
      )
      if (!current() || signal.aborted) return
      if (!pending) {
        if (!result.confirmation) throw new Error('Could not get a retention preview.')
        return setPending({
          policy,
          collection: selected,
          standing,
          confirmation: result.confirmation,
          matched: result.matched,
          more: result.more,
        })
      }
      setPending(undefined)
      setNotice(standing ? 'Retention rule saved.' : 'Records removed · ' + result.removed)
      if (standing) refresh()
      else source.refresh()
    })
  return (
    <Loaded load={load} what="app storage">
      {usage => (
        <Surface border pad="md" gap="sm">
          <h4 className="font-medium">Stored records</h4>
          {usage.collections.map(row => (
            <Stack key={row.collection} gap="xs">
              <strong>
                <Masked text={row.collection} />
              </strong>
              <p className="text-sm">
                {row.records} records · {row.text_bytes} bytes of text ·{' '}
                {row.prune.keep === 'all'
                  ? 'Keep all'
                  : row.prune.keep === 'newest'
                    ? 'Newest ' + row.prune.n
                    : row.prune.keep === 'for'
                      ? 'Keep for ' +
                        (row.prune.days ?? 0) +
                        ' days and ' +
                        (row.prune.hours ?? 0) +
                        ' hours'
                      : 'Completed for ' + (row.prune.after_days ?? 0) + ' days'}
              </p>
            </Stack>
          ))}
          <p className="text-sm">Saved document versions · {usage.versions}</p>
          {pending ? (
            <Stack gap="sm">
              <p>
                Collection · <Masked text={pending.collection} />
              </p>
              <p>
                {pending.standing
                  ? pending.policy.keep === 'all'
                    ? 'Turn off automatic pruning?'
                    : 'Apply this rule to existing and future records every five minutes?'
                  : 'Delete this batch now?'}
              </p>
              <p>
                Selected records · {pending.matched}
                {pending.more ? ' plus more in later batches' : ''}
              </p>
              {pending.policy.keep !== 'all' && (
                <p>
                  Deleting records also permanently removes their documents, version history and
                  replies. This cannot be undone.
                </p>
              )}
              <Row wrap gap="sm">
                <Button
                  disabled={busy}
                  onClick={() => {
                    setPending(undefined)
                    fail(null)
                  }}
                >
                  Cancel
                </Button>
                <Button
                  disabled={busy}
                  variant={pending.policy.keep === 'all' ? 'filled' : 'filled-danger'}
                  onClick={() => send(pending.standing)}
                >
                  {pending.standing ? 'Save rule' : 'Delete batch'}
                </Button>
              </Row>
            </Stack>
          ) : (
            <Stack
              as="fieldset"
              gap="sm"
              disabled={busy || usage.revision !== app.revision}
              place="min-w-0"
            >
              <Select
                label="Collection"
                value={selected}
                onChange={e => {
                  select(e.target.value)
                  choose('all')
                  setField('')
                }}
              >
                {usage.collections.map(row => (
                  <option value={row.collection} key={row.collection}>
                    {row.collection}
                  </option>
                ))}
              </Select>
              <Select label="Retention rule" value={mode} onChange={e => choose(e.target.value)}>
                <option value="all">Keep all records</option>
                <option value="newest">Keep the newest records</option>
                <option value="for">Keep for a number of days</option>
                {!!fields.length && <option value="until_done">Remove completed records</option>}
              </Select>
              {mode === 'until_done' && (
                <Select
                  label="Completion field"
                  value={field || fields[0]?.name}
                  onChange={e => setField(e.target.value)}
                >
                  {fields.map(f => (
                    <option key={f.name} value={f.name}>
                      {f.name}
                    </option>
                  ))}
                </Select>
              )}
              {mode !== 'all' && (
                <TextField
                  label={mode === 'newest' ? 'Records to keep' : 'Days to keep'}
                  inputMode="numeric"
                  value={number}
                  onChange={e => setNumber(e.target.value)}
                />
              )}
              <Row gap="sm" wrap>
                <Button size="md" onClick={() => send(true)}>
                  Review automatic rule
                </Button>
                {mode !== 'all' && (
                  <Button size="md" onClick={() => send(false)}>
                    Preview one-time cleanup
                  </Button>
                )}
              </Row>
            </Stack>
          )}
          {notice && <p role="status">{notice}</p>}
          {error && (
            <p role="alert" className="text-sm text-error">
              {error}
            </p>
          )}
        </Surface>
      )}
    </Loaded>
  )
}
