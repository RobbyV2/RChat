'use client'

import { Loaded, useAccountWork } from './loaded'
import { instanceName } from '../lib/names'
import { Name } from './name'
import { useAccount } from '../lib/client/react'
import { useId, useState } from 'react'
import { limitsOf } from '../lib/instance_limits'
import { featureAt, isUnsupported } from '../lib/place/feature'
import { fileExpiry, type FileExpiryState, type PlaceFileExpiry } from '../lib/place/file_expiry'
import { HostedServer, type P2pRoom } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { errorText, useStore } from '../lib/store'
import { durationText } from '../lib/timeouts'
import {
  expiryChoice,
  expiryFromChoice,
  keptFullText,
  keptLimited,
  keptShown,
  keptText,
  newFilesText,
  savedText,
  serverLifetime,
  uploadHint,
  type ExpiryForm,
  type ExpiryMode,
  type ExpiryUnit,
} from '../lib/upload_expiry'
import { Button, TextField } from './controls'
import { Row, Stack } from './layout'
import { Chips, FieldError, sectionCls } from './ui'
import { useInstanceLabel } from './instance_badge'

// Seconds a file posted now in `server` stays (null: until removed); DMs use the default.
export const useUploadLifetime = (server: string | null | undefined) => {
  const base = useStore(s => limitsOf(s.instance).media_retention_secs)
  const cap = useStore(s => s.settings.upload_expiry_max_days ?? 0)
  const choice = useStore(s => (server ? s.servers[server]?.upload_expiry : undefined))
  const ttl = useStore(s => (server ? s.servers[server]?.upload_ttl : undefined))
  return server ? serverLifetime({ upload_expiry: choice, upload_ttl: ttl }, cap, base) : base
}

// What happens to a file uploaded now in `server`, in words.
export const useUploadHint = (server: string | null | undefined) => {
  const base = useStore(s => limitsOf(s.instance).media_retention_secs)
  const limited = useStore(s => keptLimited(s.instance))
  return uploadHint(useUploadLifetime(server), base, limited)
}

const UNITS: { value: ExpiryUnit; label: string }[] = [
  { value: 'hours', label: 'Hours' },
  { value: 'days', label: 'Days' },
]

// How long files uploaded in a server stay. For people with the Manage server permission.
export function ServerUploadExpiry({ server }: { server: string }) {
  return <FileExpirySection place={HostedServer.open(useAccount(), server)} />
}

// How long the files posted in a server or a room stay, for whoever may change it; everyone else
// in a room reads what it is.
export function FileExpirySection({ place }: { place: HostedServer | P2pRoom }) {
  const expiry = featureAt(fileExpiry, place)
  if (isUnsupported(expiry)) return null
  return <Section expiry={expiry} />
}

function Section({ expiry }: { expiry: PlaceFileExpiry }) {
  const { rev } = useLive(expiry.facts)
  const [load] = useAccountWork(() => expiry.load(), [expiry, rev])
  return (
    <>
      <p className={sectionCls}>File expiry</p>
      <Loaded load={load} what="this setting">
        {first => <ExpiryFields key={rev} expiry={expiry} first={first} />}
      </Loaded>
    </>
  )
}

function ExpiryFields({ expiry, first }: { expiry: PlaceFileExpiry; first: FileExpiryState }) {
  const { lifetime: session } = useAccount()
  const { label } = useInstanceLabel()
  const facts = useLive(expiry.facts)
  const { cap, editable } = facts
  const base = facts.base ?? 0
  const [saved, setSaved] = useState<FileExpiryState>(first)
  const [form, setForm] = useState<ExpiryForm>(() => expiryChoice(first.choice))
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState(false)
  const amountId = useId()
  // `revert`: a chip saved at once goes back to the stored choice when the save fails.
  const save = (next: ExpiryForm, revert = false) => {
    const choice = expiryFromChoice(next)
    setDone(false)
    if (!choice) return setError('Choose a whole number from 1 hour to 365 days.')
    setSaving(true)
    setError(null)
    expiry
      .save(choice)
      .then(
        session.inSession(s => {
          setSaved(s)
          setDone(true)
        }),
        (err: unknown) => {
          setError(errorText(err))
          if (revert) setForm(expiryChoice(saved.choice))
        }
      )
      .finally(() => setSaving(false))
  }
  const pick = (mode: ExpiryMode) => {
    const next = { ...form, mode }
    setForm(next)
    if (mode !== 'custom') save(next, true)
  }
  const modes: { value: ExpiryMode; label: string }[] = [
    ...(facts.base === null
      ? []
      : [{ value: 'default' as const, label: `Default (${durationText(base)})` }]),
    { value: 'custom', label: 'Custom' },
    ...(cap === 0 || form.mode === 'never' ? [{ value: 'never' as const, label: 'Never' }] : []),
  ]
  const now = saved.lifetime(cap, base)
  const { kept, owner } = saved
  const full = keptFullText(kept, owner, now, base)
  return (
    <Stack data-upload-expiry gap="sm">
      <p className="text-xs text-on-surface-variant">{facts.lead}</p>
      {editable && <Chips label="File expiry" value={form.mode} options={modes} onChange={pick} />}
      {editable && form.mode === 'custom' && (
        <Row
          as="form"
          gap="sm"
          wrap
          onSubmit={e => {
            e.preventDefault()
            save(form)
          }}
        >
          <label htmlFor={amountId} className="sr-only">
            Time
          </label>
          <TextField
            maxWidth={24}
            grow={false}
            id={amountId}
            type="number"
            inputMode="numeric"
            min={1}
            max={form.unit === 'days' ? 365 : 8760}
            value={Number.isFinite(form.amount) ? form.amount : ''}
            onChange={e => setForm({ ...form, amount: e.target.valueAsNumber })}
            named="outside"
          />
          <Chips
            label="Unit"
            value={form.unit}
            options={UNITS}
            onChange={unit => setForm({ ...form, unit })}
          />
          <Button type="submit" variant="filled" size="md" disabled={saving}>
            Save
          </Button>
        </Row>
      )}
      <p data-upload-expiry-now className="text-xs text-on-surface-variant">
        {facts.covers === 'new' ? 'New files' : 'Files'}: {newFilesText(kept, owner, now, base)}.
        {cap > 0 && (
          <>
            {' '}
            <Name of={instanceName(label)} /> removes files after {durationText(cap * 86400)} at
            most.
          </>
        )}
      </p>
      {!editable && (
        <p className="text-xs text-on-surface-variant">
          Only members with Manage server can change this.
        </p>
      )}
      {kept && keptShown(kept, now, base) && (
        <p data-upload-kept className="text-xs text-on-surface-variant">
          {keptText(kept, owner)}.
        </p>
      )}
      {full && (
        <p data-upload-kept-full className="text-xs text-on-surface">
          {full}
        </p>
      )}
      {done && !error && (
        <span role="status" className="text-xs text-on-surface">
          {savedText(saved.extended, base)}
        </span>
      )}
      <FieldError message={error} />
    </Stack>
  )
}
