'use client'

import { useState } from 'react'
import { useStore } from '../lib/client/react'
import { readQuiet, type QuietHours, type PushKind } from '../lib/notify'
import { Button, TextField } from './controls'
import { Grid, Stack } from './layout'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { PageHeading } from './settings_page'
import { rowInsetLook } from '../lib/layout'

const kinds = [
  ['dms', 'Direct messages'],
  ['mentions', 'Mentions and reactions'],
  ['replies', 'Replies'],
  ['calls', 'Incoming calls'],
  ['friend_requests', 'Friend requests'],
  ['p2p_wakes', 'Wake this account for peer messages'],
] as const satisfies ReadonlyArray<readonly [PushKind, string]>

function localZone() {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'
}
const clockText = (n: number) =>
  String(Math.floor(n / 60)).padStart(2, '0') + ':' + String(n % 60).padStart(2, '0')
const minutes = (s: string) =>
  /^\d\d:\d\d$/.test(s) ? Number(s.slice(0, 2)) * 60 + Number(s.slice(3)) : NaN

function QuietForm({
  quiet,
  save,
}: {
  quiet: QuietHours | null
  save: (q: QuietHours | null) => void
}) {
  const [start, setStart] = useState(clockText(quiet?.start ?? 1320))
  const [end, setEnd] = useState(clockText(quiet?.end ?? 420))
  const [zone, setZone] = useState(quiet?.zone ?? localZone)
  const [error, setError] = useState('')
  return (
    <Stack gap="sm">
      <SettingSwitch
        label="Quiet hours"
        value={quiet !== null}
        onChange={on => save(on ? { start: 1320, end: 420, zone: localZone() } : null)}
      />
      {quiet && (
        <SettingNotes>
          <Stack
            as="form"
            gap="sm"
            look="@container"
            onSubmit={e => {
              e.preventDefault()
              const value = readQuiet({
                start: minutes(start),
                end: minutes(end),
                zone: zone.trim(),
              })
              if (!value) {
                setError(
                  'Choose different start and end times and enter an IANA time zone, such as Europe/Berlin.'
                )
                return
              }
              setError('')
              save(value)
            }}
          >
            <Grid cols={1} gap="sm" look="@xs:grid-cols-2">
              <TextField
                type="time"
                required
                label="From"
                value={start}
                onChange={e => setStart(e.target.value)}
              />
              <TextField
                type="time"
                required
                label="Until"
                value={end}
                onChange={e => setEnd(e.target.value)}
              />
            </Grid>
            <TextField
              required
              label="Time zone"
              value={zone}
              autoComplete="off"
              maxLength={100}
              onChange={e => setZone(e.target.value)}
            />
            {error && (
              <p role="alert" className="text-xs text-error">
                {error}
              </p>
            )}
            <Button type="submit">Save quiet hours</Button>
          </Stack>
        </SettingNotes>
      )}
    </Stack>
  )
}

export function PushAccountSettings() {
  const prefs = useStore(s => s.notifyPrefs)
  const setKind = useStore(s => s.setNotifyKind)
  const setQuiet = useStore(s => s.setQuietHours)
  const supported = useStore(s => !!s.me && s.instance?.features?.web_push === true)
  const peerWakes = useStore(s => s.instance?.features?.peer_wakes === true)
  if (!supported) return null
  const quiet = prefs.quietHours ?? null
  const choices = kinds.filter(([key]) => key !== 'p2p_wakes' || peerWakes)
  const count = choices.filter(([key]) => prefs.kinds?.[key] !== false).length
  return (
    <section>
      <PageHeading>Account notifications</PageHeading>
      <details>
        <summary
          className={`${rowInsetLook} app-target cursor-pointer text-sm font-medium wrap-anywhere`}
        >
          Alert types{' '}
          <span className="text-xs font-normal text-on-surface-variant">
            {count} of {choices.length} on
          </span>
        </summary>
        {choices.map(([key, label]) => (
          <SettingSwitch
            key={key}
            label={label}
            value={prefs.kinds?.[key] !== false}
            onChange={on => setKind(key, on)}
          />
        ))}
      </details>
      <QuietForm key={JSON.stringify(quiet)} quiet={quiet} save={setQuiet} />
    </section>
  )
}
