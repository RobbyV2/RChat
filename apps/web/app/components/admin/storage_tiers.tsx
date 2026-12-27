'use client'

import { useState } from 'react'
import { ask, asked, ops } from '../../lib/asks'
import {
  storageOperation,
  type StorageReply,
  type StorageRule,
  type StorageStatus,
} from '../../lib/admin/infrastructure_storage'
import {
  coldUnavailable,
  filecoinChanges,
  sameTierPolicy,
  tierLimits,
  type FilecoinDraft,
} from '../../lib/admin/storage_tiers'
import { Button, CheckRow, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { PageRow } from '../settings_page'
import { FieldError } from '../ui'
import { useUnsaved } from '../unsaved'
import { useOperatorAction } from './infrastructure'

export function FilecoinControls({
  storage,
  locked,
  saved,
}: StorageReply & { saved: (reply: StorageReply) => void }) {
  const current = storage.filecoin
  const [draft, setDraft] = useState<FilecoinDraft>({})
  const { busy, error, submit, clear } = useOperatorAction()
  const patch = filecoinChanges(current, draft, locked)
  const changed = !!patch && Object.keys(patch).length > 0
  const reset = () => {
    clear()
    setDraft({})
  }
  const save = () => {
    if (!patch || !changed || busy) return
    submit(
      ask.call(storageOperation(ops.admin_update_infrastructure), { body: patch }),
      result => {
        setDraft({})
        saved(result)
      },
      asked(ask.call(storageOperation(ops.admin_infrastructure), {}), fresh => {
        if (
          !sameTierPolicy(current, fresh.storage.filecoin) ||
          Object.keys(patch).some(key => fresh.locked.includes(key))
        )
          throw new Error('Filecoin settings changed. Refresh before saving.')
      })
    )
  }
  const inPage = useUnsaved({
    dirty: !patch || changed,
    valid: !!patch,
    saving: busy,
    save,
    reset,
  })
  return (
    <Surface radius="lg" gap="sm" pad="md">
      <h3 className="font-medium">Filecoin tiers for IPFS files</h3>
      <Stack as="fieldset" disabled={busy} gap="sm" place="min-w-0">
        <PageRow id="filecoin">
          <CheckRow
            label="Enable Filecoin schedules"
            checked={draft.filecoin ?? current.enabled}
            disabled={locked.includes('filecoin')}
            line={locked.includes('filecoin') ? 'Set by server configuration' : undefined}
            onChange={filecoin => setDraft({ ...draft, filecoin })}
          />
        </PageRow>
        {tierLimits.map(({ key, field, label, max }) => (
          <PageRow key={key} id={key}>
            <TextField
              label={label}
              type="number"
              min={0}
              max={max}
              step={1}
              required
              value={draft[key] ?? current[field]}
              disabled={locked.includes(key)}
              onChange={e => setDraft({ ...draft, [key]: e.target.value })}
            />
            <p className="text-xs text-on-surface-variant">
              {locked.includes(key)
                ? 'Set by server configuration'
                : 'Whole number from 0 to ' + max}
            </p>
          </PageRow>
        ))}
      </Stack>
      <Stack gap="xs" text="sm">
        <p>
          The cap applies to the total monthly rate of all active commitments. Zero blocks new
          commitments.
        </p>
        {current.enabled ? (
          <>
            <p>
              {current.committed_month == null
                ? 'Committed rate unavailable.'
                : 'Committed rate · ' + current.committed_month + ' USDFC per month'}
            </p>
            {current.warm === 'wallet_required' && <p>Add a wallet to use Filecoin</p>}
            {current.warm === 'low_balance' ? (
              <p>Filecoin storage is paused: the wallet needs USDFC. New files stay on IPFS.</p>
            ) : (
              <p>Warm transfers and wallet setup are unavailable on this server.</p>
            )}
            <p>{coldUnavailable}</p>
            {current.local_staging && (
              <p>
                A local calibration provider is configured. Uploaders can explicitly stage and
                verify an encrypted IPFS pin when its file type has a warm delay of zero days, the
                size minimum is zero and the cap is positive. This makes no paid commitment.
              </p>
            )}
            {!storage.ready.includes('ipfs') && <p>Hosted IPFS uploads are unavailable.</p>}
            {current.minimum_exceeds_upload_limit && (
              <p className="text-error">The minimum exceeds this site’s upload limit.</p>
            )}
            <p>
              {current.schedules.length
                ? 'Scheduled file types · ' + current.schedules.length
                : 'No file types scheduled.'}{' '}
              Edit a file type below to set its schedule. Saving a schedule does not move files or
              spend funds. Temporary IPFS pins are excluded from automatic transfers.
            </p>
          </>
        ) : (
          <p>Filecoin is off. Saved schedules are inactive.</p>
        )}
      </Stack>
      <FieldError message={patch ? error : 'Enter whole numbers within the limits shown.'} />
      {!inPage && (
        <Row wrap gap="sm">
          <Button variant="filled" busy={busy} disabled={!changed} onClick={save}>
            Save Filecoin settings
          </Button>
          <Button disabled={busy || (!changed && !!patch)} onClick={reset}>
            Discard edits
          </Button>
        </Row>
      )}
    </Surface>
  )
}

export function TierEditor({
  tiers,
  onChange,
}: {
  tiers: StorageRule['tiers']
  onChange: (tiers: StorageRule['tiers']) => void
}) {
  return (
    <Stack gap="sm">
      <CheckRow
        label="Schedule Filecoin tiers for IPFS files"
        checked={tiers !== null}
        onChange={on => onChange(on ? { warm_after_days: 30, cold_after_days: null } : null)}
      />
      {tiers && (
        <>
          <TextField
            label="Days unread before warm storage"
            type="number"
            min={0}
            max={65535}
            required
            value={Number.isNaN(tiers.warm_after_days) ? '' : tiers.warm_after_days}
            onChange={e => onChange({ ...tiers, warm_after_days: e.target.valueAsNumber })}
          />
          <TextField
            label="Days unread before cold storage (optional)"
            type="number"
            min={1}
            max={65535}
            value={tiers.cold_after_days ?? ''}
            onChange={e =>
              onChange({
                ...tiers,
                cold_after_days: e.target.value === '' ? null : e.target.valueAsNumber,
              })
            }
          />
          <p className="text-sm">{coldUnavailable}</p>
          <p className="text-sm">
            Leave cold storage blank to keep warm copies. Both schedules are inactive while the
            services are unavailable.
          </p>
        </>
      )}
    </Stack>
  )
}

export function TierSummary({ row, status }: { row: StorageRule; status: StorageStatus }) {
  const schedule = status.filecoin.schedules.find(s => s.class === row.class)
  if (!status.filecoin.enabled || !row.tiers || !schedule) return null
  const cutoff = (seconds: number) => new Date(seconds * 1000).toLocaleString()
  return (
    <Stack gap="xs" text="sm">
      <p>Filecoin schedule · Inactive</p>
      {schedule.excluded_temporary_pins > 0 && (
        <p>Temporary IPFS pins excluded · {schedule.excluded_temporary_pins}</p>
      )}
      <p>
        Warm after {row.tiers.warm_after_days} days unread · Last read by{' '}
        {cutoff(schedule.warm_read_by)}
      </p>
      {row.tiers.cold_after_days != null && schedule.cold_read_by != null && (
        <p>
          Cold after {row.tiers.cold_after_days} days unread · Last read by{' '}
          {cutoff(schedule.cold_read_by)}
        </p>
      )}
    </Stack>
  )
}
