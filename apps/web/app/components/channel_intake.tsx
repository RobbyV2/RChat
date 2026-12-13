'use client'

import { useId, useMemo, useState } from 'react'
import {
  channelSettings,
  type ChannelRow,
  type ChannelSettings,
} from '../lib/place/channel_settings'
import { channelFeatures } from '../lib/place/features'
import { featureAt, isUnsupported } from '../lib/place/feature'
import type { HostedServer, P2pRoom } from '../lib/place/place'
import { useLive } from '../lib/place/react'
import { Button, TextField } from './controls'
import { Row, Stack } from './layout'
import { SettingSwitch } from './settings_fields'
import { FieldError } from './ui'

type ChannelPlace = HostedServer | P2pRoom

export function ChannelIntake({
  place,
  row,
  max,
  settings,
}: {
  place: ChannelPlace
  row: ChannelRow
  max: number
  settings: ChannelSettings
}) {
  const [open, setOpen] = useState(false)
  return (
    <details open={open} onToggle={e => setOpen(e.currentTarget.open)}>
      <summary className="cursor-pointer text-sm font-medium">What this channel takes</summary>
      {open && (
        <IntakeFields
          key={row.followsMax ?? 'default'}
          place={place}
          row={row}
          max={max}
          settings={settings}
        />
      )}
    </details>
  )
}

function IntakeFields({
  showWebhooks = true,
  place,
  row,
  max,
  settings,
}: {
  showWebhooks?: boolean
  place: ChannelPlace
  row: ChannelRow
  max: number
  settings: ChannelSettings
}) {
  const features = useMemo(() => channelFeatures(place, row.key), [place, row.key])
  const page = useLive(features.page!)
  const webhooks = page.groups
    .flatMap(group => group.rows)
    .find(feature => feature.key === 'incoming_webhooks')
  const id = useId()
  const [text, setText] = useState(row.followsMax?.toString() ?? '')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const limit = text.trim() === '' ? null : Number(text)
  const invalid =
    limit !== null && (!Number.isSafeInteger(limit) || limit < 0 || (max > 0 && limit > max))
  const save = async (run: () => Promise<string | null>) => {
    setBusy(true)
    setError(await run())
    setBusy(false)
  }
  return (
    <Stack gap="xs">
      <SettingSwitch
        label="Members can post"
        hint="When off, only followed channels and webhooks post here."
        value={row.memberPosts === true}
        disabled={busy}
        onChange={value => void save(() => settings.setMemberPosts(row.key, value))}
      />
      {showWebhooks && webhooks && (
        <>
          <SettingSwitch
            label="Webhooks"
            hint="Allow incoming webhooks to post in this channel."
            value={webhooks.on}
            disabled={busy || !page.editable || webhooks.above !== null}
            onChange={value => void save(() => features.set('incoming_webhooks', value))}
          />
          {webhooks.above && <p className="text-xs text-on-surface-variant">{webhooks.above}</p>}
        </>
      )}
      <Row
        as="form"
        gap="sm"
        wrap
        onSubmit={e => {
          e.preventDefault()
          if (!busy && !invalid && limit !== row.followsMax)
            void save(() => settings.setFollowsMax(row.key, limit))
        }}
      >
        <label htmlFor={id} className="text-sm">
          Maximum followed channels
        </label>
        <TextField
          width={24}
          id={id}
          type="number"
          min={0}
          max={max || undefined}
          step={1}
          inputMode="numeric"
          aria-describedby={`${id}-hint`}
          aria-invalid={invalid}
          size="sm"
          fill={false}
          named="outside"
          disabled={busy}
          value={text}
          onChange={e => {
            setText(e.target.value)
            setError(null)
          }}
        />
        <Button type="submit" disabled={busy || invalid || limit === row.followsMax}>
          Save limit
        </Button>
      </Row>
      <p id={`${id}-hint`} className="text-xs text-on-surface-variant">
        {max ? `Leave empty to use the limit of ${max}.` : 'Leave empty for no limit.'}
      </p>
      <FieldError message={invalid ? 'Enter a whole number within the limit.' : error} />
    </Stack>
  )
}

function SelectedChannel({
  place,
  settings,
  channel,
}: {
  place: ChannelPlace
  settings: ChannelSettings
  channel: string
}) {
  const state = useLive(settings.state)
  const row = state.rows.find(row => row.key === channel)
  return state.canManage && row && row.memberPosts !== null ? (
    <Stack gap="xs">
      <h3 className="text-sm font-medium">What this channel takes</h3>
      <IntakeFields
        key={row.followsMax ?? 'default'}
        place={place}
        row={row}
        settings={settings}
        max={state.maxFollows}
        showWebhooks={false}
      />
    </Stack>
  ) : null
}

export function ChannelPostingPanel({ place, channel }: { place: ChannelPlace; channel: string }) {
  const settings = featureAt(channelSettings, place)
  return isUnsupported(settings) ? null : (
    <SelectedChannel place={place} settings={settings} channel={channel} />
  )
}
