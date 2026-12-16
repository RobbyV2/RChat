'use client'

import { useId, useState } from 'react'
import { CalendarDays, Play, RotateCcw } from 'lucide-react'
import { useStore } from '../../lib/client/react'
import { seasonDates, todayLine } from '../../lib/fx/calendar_text'
import { heldBackLine } from '../../lib/fx/gate'
import type { FxPrefs } from '../../lib/fx/prefs'
import { SEASONS, type SeasonId } from '../../lib/fx/seasons'
import { MOTION_CHOICES } from '../../lib/motion/setting'
import { notAName } from '../../lib/names'
import { Button, Select, SwitchRow } from '../controls'
import { LabelText, useInstanceLabel } from '../instance_badge'
import { Row, Stack, Surface } from '../layout'
import { Choice, SettingNotes, SettingRow } from '../settings_fields'
import { Dialog, FieldError } from '../ui'
import { FxLayer, useFx, useFxHost } from './fx_layer'

const hemisphere = [
  { value: 'auto', label: 'Automatic' },
  { value: 'north', label: 'Northern' },
  { value: 'south', label: 'Southern' },
] as const

const pad = (n: number) => String(n).padStart(2, '0')
const calendarMonth = (m: number) =>
  new Date(Date.UTC(2000, m - 1, 1)).toLocaleDateString(undefined, {
    month: 'long',
    timeZone: 'UTC',
  })

// Never request, infer or store a birth year. Month and day stay local until Save.
export function Birthday({
  value,
  change,
}: {
  value: string | null
  change: (next: string | null) => void
}) {
  const [month, setMonth] = useState(value?.slice(0, 2) ?? '')
  const [day, setDay] = useState(value?.slice(3, 5) ?? '')
  const days = month ? new Date(Date.UTC(2000, Number(month), 0)).getUTCDate() : 0
  const valid = !!day && Number(day) <= days
  const next = valid ? `${month}-${day}` : null
  return (
    <SettingRow
      title="My birthday"
      line="Show a birthday greeting on this device. Your birthday stays here."
      control={
        <Row gap="sm" wrap align="end" role="group" aria-label="My birthday">
          <Select
            label="Month"
            width={40}
            size="sm"
            value={month}
            onChange={e => {
              const picked = e.target.value
              setMonth(picked)
              if (!picked || Number(day) > new Date(Date.UTC(2000, Number(picked), 0)).getUTCDate())
                setDay('')
            }}
          >
            <option value="">Choose</option>
            {Array.from({ length: 12 }, (_, index) => (
              <option key={index} value={pad(index + 1)}>
                {calendarMonth(index + 1)}
              </option>
            ))}
          </Select>
          <Select
            label="Day"
            width={28}
            size="sm"
            value={day}
            disabled={!month}
            onChange={e => setDay(e.target.value)}
          >
            <option value="">Choose</option>
            {Array.from({ length: days }, (_, index) => (
              <option key={index} value={pad(index + 1)}>
                {index + 1}
              </option>
            ))}
          </Select>
          <Button
            variant="tonal"
            disabled={!next || next === value}
            onClick={() => next && change(next)}
          >
            Save birthday
          </Button>
          {value && <Button onClick={() => change(null)}>Clear birthday</Button>}
        </Row>
      }
    />
  )
}

export function Celebrations({
  day,
  allow,
  off,
  change,
}: {
  day: number
  allow: 'all' | readonly SeasonId[]
  off: readonly SeasonId[]
  change: (next: SeasonId[]) => void
}) {
  const hint = useId()
  return (
    <Stack gap="xs" divided>
      {SEASONS.map(season => {
        const { id, label } = season
        const permitted = allow === 'all' || allow.includes(id)
        const on = !off.includes(id)
        return (
          <SwitchRow
            key={id}
            label={notAName(label)}
            checked={permitted && on}
            disabled={!permitted}
            hintId={`${hint}-${id}`}
            hint={notAName(permitted ? seasonDates(season, day) : 'Turned off on this site')}
            onClick={() => change(on ? [...off, id] : off.filter(value => value !== id))}
          />
        )
      })}
    </Stack>
  )
}

function Preview() {
  const fx = useFx()
  const host = useFxHost()
  if (!fx) return null
  const line = todayLine(fx.tab.today())
  return (
    <Surface pad="md" tone="low" gap="sm">
      <Row gap="sm" wrap justify="between">
        <p className="min-w-0 flex-1 text-sm">{line}</p>
        <Button
          icon={Play}
          variant="tonal"
          disabled={!host?.handle.enabled('manual')}
          onClick={() => host?.handle.play({ kind: 'manual', effect: 'preview' })}
        >
          Preview
        </Button>
      </Row>
    </Surface>
  )
}

const kinds = [
  ['reactions', 'Reaction confetti', 'Play a burst at a live reaction.'],
  ['messages', 'Message effects', 'Celebrate phrases like “congrats” in live messages.'],
  ['eggs', 'Easter eggs', 'Let hidden commands play effects.'],
  ['moments', 'Fun moments', 'Show milestones, streaks and anniversary greetings.'],
] as const

export function FxSettings() {
  const fx = useFx()
  const { label } = useInstanceLabel()
  const streamer = useStore(s => s.streamer)
  const [showDates, setShowDates] = useState(false)
  const hint = useId()
  if (!fx) return null
  const { profile, policy, tab } = fx
  const prefs = profile.prefs()
  const { instanceOn, allow } = policy.get()
  const input = tab.runtime.input('manual')
  const reason = heldBackLine(input, label)
  const count = SEASONS.filter(
    ({ id }) => (allow === 'all' || allow.includes(id)) && !prefs.seasonOff.includes(id)
  ).length
  const edit = (patch: Partial<Omit<FxPrefs, 'v'>>) => profile.change(patch)
  return (
    <Stack gap="sm" data-fx-settings="">
      <SwitchRow
        checked={instanceOn && prefs.on}
        disabled={!instanceOn}
        label="Fun effects"
        hint="Seasonal pictures, confetti and surprises in the app."
        hintId={hint}
        onClick={() => edit({ on: !prefs.on })}
      />
      <SettingNotes gap="sm">
        {reason && (
          <Row gap="sm" wrap>
            <p className="text-sm text-on-surface-variant" role="status">
              <LabelText text={reason} name={label} />
            </p>
            {input.paused && (
              <Button icon={RotateCcw} onClick={() => tab.runtime.reset()}>
                Reset effects
              </Button>
            )}
          </Row>
        )}
        <FieldError
          message={
            profile.durable()
              ? null
              : 'Device storage is unavailable. Changes last until you leave this account.'
          }
        />
      </SettingNotes>
      {prefs.on && instanceOn && (
        <>
          <SwitchRow
            checked={prefs.seasons}
            label="Seasonal effects"
            hint="Show a short celebration in empty spaces."
            hintId={`${hint}-seasons`}
            onClick={() => edit({ seasons: !prefs.seasons })}
          />
          {prefs.seasons && (
            <SettingNotes gap="sm">
              <FxLayer area="preview">
                <Preview />
              </FxLayer>
              <Button
                align="start"
                aria-haspopup="dialog"
                icon={CalendarDays}
                onClick={() => setShowDates(true)}
              >
                Celebrations ({count} of {SEASONS.length})
              </Button>
              {showDates && (
                <Dialog title="Celebrations" onClose={() => setShowDates(false)}>
                  <Stack gap="md">
                    <Choice
                      label="Hemisphere"
                      value={prefs.hemisphere}
                      options={hemisphere}
                      onChange={value => edit({ hemisphere: value })}
                      note="Automatic uses the device time zone to choose seasonal pictures."
                    />
                    <Celebrations
                      day={tab.today().day}
                      allow={allow}
                      off={prefs.seasonOff}
                      change={seasonOff => edit({ seasonOff })}
                    />
                  </Stack>
                </Dialog>
              )}
            </SettingNotes>
          )}
          <Stack gap="none">
            {kinds.map(([key, title, description]) => (
              <SwitchRow
                key={key}
                label={title}
                hint={description}
                hintId={`${hint}-${key}`}
                checked={prefs[key]}
                onClick={() => edit({ [key]: !prefs[key] })}
              />
            ))}
            {prefs.moments && profile.member() && (
              <SwitchRow
                label="Anniversary sparkle trail"
                hint="Follows your pointer on your anniversary with full motion."
                hintId={`${hint}-trail`}
                checked={prefs.trail}
                onClick={() => edit({ trail: !prefs.trail })}
              />
            )}
          </Stack>
          <Choice
            label="Effects motion"
            value={input.motion}
            options={MOTION_CHOICES}
            onChange={profile.motion}
            note="Shared with Animations. Reduced shows still pictures."
          />
          {prefs.moments && profile.member() && !streamer && !input.sharingScreen && (
            <Birthday
              key={`${fx.account.renderKey}-${prefs.birthday ?? 'none'}`}
              value={prefs.birthday}
              change={birthday => edit({ birthday })}
            />
          )}
        </>
      )}
    </Stack>
  )
}
