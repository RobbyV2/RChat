'use client'

import { useState } from 'react'
import { useStore } from '../lib/client/react'
import { readQuiet, type QuietHours, type PushKind } from '../lib/notify'
import { Button, TextField } from './controls'
import { Row, Stack } from './layout'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { sectionCls } from './ui'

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
          <form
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
            <Stack gap="sm">
              <Row gap="sm" wrap>
                <label className="text-sm">
                  From
                  <TextField
                    type="time"
                    required
                    named="outside"
                    value={start}
                    onChange={e => setStart(e.target.value)}
                  />
                </label>
                <label className="text-sm">
                  Until
                  <TextField
                    type="time"
                    required
                    named="outside"
                    value={end}
                    onChange={e => setEnd(e.target.value)}
                  />
                </label>
              </Row>
              <label className="text-sm">
                Time zone
                <TextField
                  required
                  named="outside"
                  value={zone}
                  autoComplete="off"
                  maxLength={100}
                  onChange={e => setZone(e.target.value)}
                />
              </label>
              {error && (
                <p role="alert" className="text-xs text-error">
                  {error}
                </p>
              )}
              <Button type="submit">Save quiet hours</Button>
            </Stack>
          </form>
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
      <p className={sectionCls}>Account notifications</p>
      <SettingNotes>
        <details>
          <summary className="cursor-pointer text-sm font-medium">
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
      </SettingNotes>
      <QuietForm key={JSON.stringify(quiet)} quiet={quiet} save={setQuiet} />
    </section>
  )
}
