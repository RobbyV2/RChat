'use client'

import { useState } from 'react'
import { ask, asked, ops } from '../../lib/asks'
import {
  checkStorageEdit,
  editRule,
  fileLabels,
  publicCopy,
  ruleProblem,
  storageOperation,
  storeLabels,
  stores,
  type StorageReply,
  type StorageRule,
  type StorageStatus,
  type Store,
} from '../../lib/admin/infrastructure_storage'
import { Button, CheckRow, Select } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { PageRow } from '../settings_page'
import { Dialog, DialogActions, FieldError } from '../ui'
import { OperatorPanel, useOperatorAction } from './infrastructure'
import { FilecoinControls, TierEditor, TierSummary } from './storage_tiers'

const readStorage = (signal?: AbortSignal) =>
  ask.call(storageOperation(ops.admin_infrastructure), { signal })

function RuleEditor({
  status,
  initial,
  close,
  saved,
}: {
  status: StorageStatus
  initial: StorageRule
  close: () => void
  saved: (data: StorageReply) => void
}) {
  const [row, change] = useState(initial)
  const [understood, confirm] = useState(false)
  const { busy, error, submit } = useOperatorAction()
  const ready = (s: Store) => status.ready.includes(s)
  const canClear = row.allowed.some(s => ready(s) && publicCopy(row, s))
  const policy = editRule(status, row, understood)
  const force = row.forced && row.forced !== initial.forced
  const expose =
    row.clear_when_public &&
    row.allowed.some(
      s => publicCopy(row, s) && (!initial.clear_when_public || !initial.allowed.includes(s))
    )
  const permanent = !initial.allowed.includes('arweave') && row.allowed.includes('arweave')
  const schedule = row.tiers !== null && JSON.stringify(row.tiers) !== JSON.stringify(initial.tiers)
  const warning = force || expose || permanent || schedule
  const invalid =
    !policy || JSON.stringify(row) === JSON.stringify(initial) || (warning && !understood)
  const set = (patch: Partial<StorageRule>) => {
    change({ ...row, ...patch })
    confirm(false)
  }
  const dismiss = () => {
    if (!busy) close()
  }
  return (
    <Dialog title={fileLabels[row.class]} full onClose={dismiss}>
      <Stack gap="md">
        <Stack as="fieldset" disabled={busy} gap="sm" place="min-w-0">
          <legend className="text-sm font-medium">Allowed destinations</legend>
          {stores.map(s => {
            const on = row.allowed.includes(s)
            return (
              <CheckRow
                key={s}
                label={storeLabels[s]}
                line={!ready(s) ? 'Unavailable for hosted uploads' : undefined}
                checked={on}
                disabled={!ready(s) && !initial.allowed.includes(s)}
                onChange={checked =>
                  set({
                    allowed: checked ? [...row.allowed, s] : row.allowed.filter(v => v !== s),
                  })
                }
              />
            )
          })}
          <Select
            label="Default"
            value={row.default}
            onChange={e => set({ default: e.target.value as Store })}
          >
            {stores.map(s => (
              <option
                key={s}
                value={s}
                disabled={!row.allowed.includes(s) || (!ready(s) && initial.default !== s)}
              >
                {storeLabels[s]}
              </option>
            ))}
          </Select>
          <Select
            label="Forced destination"
            value={row.forced ?? ''}
            onChange={e => set({ forced: (e.target.value || null) as Store | null })}
          >
            <option value="">None</option>
            {stores.map(s => (
              <option
                key={s}
                value={s}
                disabled={!row.allowed.includes(s) || (!ready(s) && initial.forced !== s)}
              >
                {storeLabels[s]}
              </option>
            ))}
          </Select>
          {(row.allowed.some(s => publicCopy(row, s)) || row.clear_when_public) && (
            <CheckRow
              label="Allow unencrypted copies in eligible public places"
              checked={row.clear_when_public}
              disabled={!canClear && !row.clear_when_public && !initial.clear_when_public}
              onChange={clear_when_public => set({ clear_when_public })}
            />
          )}
          {status.filecoin.enabled && (row.allowed.includes('ipfs') || row.tiers) && (
            <TierEditor tiers={row.tiers} onChange={tiers => set({ tiers })} />
          )}
          {!status.filecoin.enabled && initial.tiers && !row.allowed.includes('ipfs') && (
            <CheckRow
              label="Remove the inactive schedule with IPFS"
              checked={!row.tiers}
              onChange={remove => set({ tiers: remove ? null : initial.tiers })}
            />
          )}
          {force && (
            <p className="text-sm">Forcing a destination overrides server and uploader choices.</p>
          )}
          {expose && (
            <p className="text-sm text-error">Anyone can keep a public unencrypted copy.</p>
          )}
          {permanent && <p className="text-sm text-error">Arweave copies cannot be deleted.</p>}
          {warning && (
            <CheckRow label="I understand these changes" checked={understood} onChange={confirm} />
          )}
        </Stack>
        <FieldError message={ruleProblem(row) ?? error} />
        <DialogActions busy={busy} onCancel={dismiss}>
          <Button
            variant="filled"
            disabled={invalid}
            busy={busy}
            onClick={() => {
              if (policy && !invalid)
                submit(
                  ask.call(storageOperation(ops.admin_update_infrastructure), {
                    body: { storage_placement: policy },
                  }),
                  saved,
                  asked(readStorage(), fresh => checkStorageEdit(status, fresh))
                )
            }}
          >
            Save rule
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}

export function StorageRules({
  status,
  locked,
  saved,
}: {
  status: StorageStatus
  locked: boolean
  saved: (data: StorageReply) => void
}) {
  const [selected, edit] = useState<StorageRule | null>(null)
  const close = () => edit(null)
  return (
    <Stack gap="md">
      <p className="text-sm">
        This site uses {status.backend === 's3' ? 'S3' : 'database storage'}. Ready for hosted
        uploads · {status.ready.map(s => storeLabels[s]).join(', ') || 'None'}.
      </p>
      <p className="text-sm text-on-surface-variant">
        Allowing a destination does not connect to it. A forced destination overrides server rules.
        If it is unavailable, uploads of that type pause.
      </p>
      <p className="text-sm">Servers with overridden choices · {status.overridden_servers}</p>
      {locked && <p className="text-sm">The server configuration controls storage rules.</p>}
      {status.placement.rows.map(row => (
        <Surface key={row.class} radius="lg" pad="md" gap="xs">
          <Row gap="sm" justify="between" wrap>
            <h3 className="font-medium">{fileLabels[row.class]}</h3>
            {!locked && <Button onClick={() => edit(row)}>Edit rule</Button>}
          </Row>
          <p className="text-sm">Allowed · {row.allowed.map(s => storeLabels[s]).join(', ')}</p>
          <p className="text-sm">
            Default · {storeLabels[row.default]} · Forced ·{' '}
            {row.forced ? storeLabels[row.forced] : 'None'}
          </p>
          {row.forced && !status.ready.includes(row.forced) && (
            <p className="text-sm text-error">The forced destination is unavailable.</p>
          )}
          {row.clear_when_public && (
            <p className="text-sm">Unencrypted public copies allowed where eligible</p>
          )}
          <TierSummary status={status} row={row} />
          {row.also_pin_remote && <p className="text-sm">Extra IPFS pin requested</p>}
        </Surface>
      ))}
      {selected && !locked && (
        <RuleEditor
          status={status}
          initial={selected}
          close={close}
          saved={data => {
            close()
            saved(data)
          }}
        />
      )}
    </Stack>
  )
}

export function StorageSection() {
  return (
    <OperatorPanel id="storage_policy" title="File storage" read={readStorage}>
      {({ storage, locked }, _, saved) => (
        <>
          <FilecoinControls storage={storage} locked={locked} saved={saved} />
          <PageRow id="storage_placement">
            <StorageRules
              key={JSON.stringify(storage)}
              status={storage}
              locked={locked.includes('storage_placement')}
              saved={saved}
            />
          </PageRow>
        </>
      )}
    </OperatorPanel>
  )
}
