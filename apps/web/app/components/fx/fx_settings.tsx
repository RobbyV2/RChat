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
import { Button, SectionHeading, SwitchRow } from '../controls'
import { LabelText, useInstanceLabel } from '../instance_badge'
import { Row, Stack, Surface } from '../layout'
import { Chips, Dialog, FieldError, fieldCls } from '../ui'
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
  const hint = useId()
  return (
    <Stack gap="xs" as="fieldset" aria-describedby={hint}>
      <legend className="text-sm font-medium">My birthday</legend>
      <p id={hint} className="text-sm text-on-surface-variant">
        Show a birthday greeting on this device. Your birthday stays here.
      </p>
      <Row gap="sm" wrap align="end">
        <Stack as="label" gap="2xs" text="sm" place="min-w-0 flex-1">
          Month
          <select
            className={fieldCls}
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
          </select>
        </Stack>
        <Stack as="label" gap="2xs" text="sm">
          Day
          <select
            className={fieldCls}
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
          </select>
        </Stack>
      </Row>
      <Row gap="xs" justify="end" wrap>
        {value && <Button onClick={() => change(null)}>Clear birthday</Button>}
        <Button
          variant="tonal"
          disabled={!next || next === value}
          onClick={() => next && change(next)}
        >
          Save birthday
        </Button>
      </Row>
    </Stack>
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
    <Stack gap="md" data-fx-settings="">
      <SwitchRow
        checked={instanceOn && prefs.on}
        disabled={!instanceOn}
        label="Fun effects"
        hint="Seasonal pictures, confetti and surprises in the app."
        hintId={hint}
        onClick={() => edit({ on: !prefs.on })}
      />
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
      {prefs.on && instanceOn && (
        <>
          <Stack gap="xs">
            <SectionHeading>Motion</SectionHeading>
            <Chips
              label="Motion"
              value={input.motion}
              options={MOTION_CHOICES}
              onChange={profile.motion}
            />
            <p className="text-xs text-on-surface-variant">
              Shared with Animations. Reduced shows still pictures.
            </p>
          </Stack>
          <Stack gap="xs">
            <SwitchRow
              checked={prefs.seasons}
              label="Seasonal effects"
              hint="Show a short celebration in empty spaces."
              hintId={`${hint}-seasons`}
              onClick={() => edit({ seasons: !prefs.seasons })}
            />
            {prefs.seasons && (
              <>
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
                      <Stack gap="xs">
                        <SectionHeading>Hemisphere</SectionHeading>
                        <Chips
                          label="Hemisphere"
                          value={prefs.hemisphere}
                          options={hemisphere}
                          onChange={value => edit({ hemisphere: value })}
                        />
                        <p className="text-xs text-on-surface-variant">
                          Automatic uses the device time zone to choose seasonal pictures.
                        </p>
                      </Stack>
                      <Celebrations
                        day={tab.today().day}
                        allow={allow}
                        off={prefs.seasonOff}
                        change={seasonOff => edit({ seasonOff })}
                      />
                    </Stack>
                  </Dialog>
                )}
              </>
            )}
          </Stack>
          <Stack gap="xs" divided>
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
          </Stack>
          {prefs.moments && profile.member() && (
            <>
              <SwitchRow
                label="Anniversary sparkle trail"
                hint="Follows your pointer on your anniversary with full motion."
                hintId={`${hint}-trail`}
                checked={prefs.trail}
                onClick={() => edit({ trail: !prefs.trail })}
              />
              {!streamer && !input.sharingScreen && (
                <Birthday
                  key={`${fx.account.renderKey}-${prefs.birthday ?? 'none'}`}
                  value={prefs.birthday}
                  change={birthday => edit({ birthday })}
                />
              )}
            </>
          )}
        </>
      )}
    </Stack>
  )
}
