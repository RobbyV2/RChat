'use client'

import { useState } from 'react'
import { eventRoomKind, roomName, saveEvent, type EventPlace } from '../../lib/place/room_events'
import { time } from '../../lib/platform/time'
import {
  eventKind,
  eventKindLabel,
  eventProblem,
  repeatStarts,
  type EventDetails,
  type EventKind,
  type EventList,
  type ScheduledStage,
} from '../../lib/room_events'
import { localInput, localTimes, whenTitle } from '../../lib/scheduled'
import { errorText } from '../../lib/slices/ctx'
import { Button, Select, TextArea, TextField } from '../controls'
import { Grid, Row, Stack } from '../layout'
import { DialogActions, FieldError, Note } from '../ui'

type LocalTime = { text: string; choice?: number }
const inputTime = (seconds: number | null): LocalTime =>
  seconds === null
    ? { text: '' }
    : { text: localInput(seconds * 1000, seconds % 60 !== 0), choice: seconds * 1000 }

function seconds(value: LocalTime) {
  const options = localTimes(value.text)
  if (options.length === 1) return options[0] / 1000
  return value.choice !== undefined && options.includes(value.choice) ? value.choice / 1000 : NaN
}

function DateField({
  start,
  optional,
  value,
  set,
}: {
  start?: boolean
  optional?: boolean
  value: LocalTime
  set: (v: LocalTime) => void
}) {
  const options = localTimes(value.text)
  return (
    <Stack gap="xs" place="grow basis-64">
      <TextField
        label={start ? 'Starts' : optional ? 'Ends (optional)' : 'Ends'}
        type="datetime-local"
        step={value.text.length > 16 ? 1 : 60}
        required={!optional}
        value={value.text}
        onChange={e => set({ text: e.target.value })}
      />
      {options.length > 1 && (
        <Select
          label={start ? 'Start time occurs twice' : 'End time occurs twice'}
          required
          value={value.choice ?? ''}
          onChange={e => set({ ...value, choice: Number(e.target.value) })}
        >
          <option value="">Choose a time</option>
          {options.map(at => (
            <option key={at} value={at}>
              {whenTitle(at)}
            </option>
          ))}
        </Select>
      )}
    </Stack>
  )
}

const repeats = [
  ['', 'Does not repeat'],
  ['daily', 'Daily'],
  ['weekly', 'Weekly'],
  ['biweekly', 'Every two weeks'],
  ['monthly', 'Monthly'],
] as const
type Repeat = (typeof repeats)[number][0]

const channelType = (kind: EventKind) => (kind === 'stage' || kind === 'voice' ? 'voice' : 'text')
const kinds: EventKind[] = ['stage', 'voice', 'channel', 'external']

export function EventForm({
  place,
  channel,
  event,
  manageable,
  timed,
  done,
}: {
  place: EventPlace
  channel?: string
  event?: ScheduledStage
  done: (created?: EventKind) => void
} & Pick<EventList, 'manageable' | 'timed'>) {
  const supportsTimed = place.kind === 'hostedServer' && timed === true
  const fixed = event?.channel ?? channel
  const rooms = fixed ? manageable.filter(id => id === fixed) : manageable
  const initial = fixed ?? rooms[0] ?? ''
  const [ch, setCh] = useState(initial)
  const [kind, setKind] = useState<EventKind>(() =>
    event
      ? eventKind(event)
      : supportsTimed && eventRoomKind(place, initial) === 'text'
        ? 'channel'
        : 'stage'
  )
  const [title, setTitle] = useState(event?.title ?? '')
  const [description, setDescription] = useState(event?.description ?? '')
  const [location, setLocation] = useState(event?.location ?? '')
  const [starts, setStarts] = useState(() =>
    inputTime(event?.starts_at ?? (Math.ceil(time().now() / 900000) + 4) * 900)
  )
  const [end, setEnd] = useState(() => (event ? inputTime(event.ends_at) : undefined))
  const [repeat, setRepeat] = useState<Repeat>('')
  const [count, setCount] = useState(4)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const choices = rooms.filter(id => eventRoomKind(place, id) === channelType(kind))
  const available = kinds.filter(k => rooms.some(id => eventRoomKind(place, id) === channelType(k)))
  const start = seconds(starts)
  // An untouched end follows the start. Once the organizer picks a time, preserve that choice.
  const ends = end ?? inputTime(kind !== 'stage' && Number.isFinite(start) ? start + 3600 : null)
  const allowRepeat = supportsTimed && !event
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone

  const submit = async () => {
    if (busy || !choices.includes(ch)) return
    const details: EventDetails = {
      title: title.trim(),
      description,
      starts_at: start,
      ends_at: ends.text ? seconds(ends) : null,
      ...(supportsTimed && { kind }),
      ...(kind === 'external' && { location: location.trim() }),
    }
    try {
      if (allowRepeat && repeat && Number.isFinite(start))
        details.repeat_starts = repeatStarts(start, repeat, count)
      const problem = eventProblem(details, Math.floor(time().now() / 1000), event?.starts_at)
      if (problem) return setError(problem)
      setBusy(true)
      await saveEvent(place, ch, details, event?.id)
      done(event ? undefined : kind)
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Stack
      as="form"
      gap="md"
      onChange={() => setError('')}
      onSubmit={e => {
        e.preventDefault()
        void submit()
      }}
    >
      <Stack as="fieldset" disabled={busy} gap="md">
        <TextField
          label="Event title"
          required
          autoFocus
          value={title}
          onChange={e => setTitle(e.target.value)}
        />
        <Grid cols={supportsTimed ? { base: 1, sm: 2 } : 1} gap="md">
          {supportsTimed && (
            <Select
              label="Event type"
              value={available.includes(kind) ? kind : ''}
              required
              disabled={!!event}
              onChange={e => {
                const next = available.find(k => k === e.target.value)
                if (!next) return
                const type = channelType(next)
                if (eventRoomKind(place, ch) !== type)
                  setCh(rooms.find(id => eventRoomKind(place, id) === type) ?? '')
                setKind(next)
              }}
            >
              {!available.includes(kind) && <option value="">Choose an event type</option>}
              {available.map(k => (
                <option key={k} value={k}>
                  {eventKindLabel({ kind: k })}
                </option>
              ))}
            </Select>
          )}
          <Select
            label={
              !supportsTimed ? 'Room' : channelType(kind) === 'voice' ? 'Voice channel' : 'Channel'
            }
            value={choices.includes(ch) ? ch : ''}
            required
            disabled={!!fixed}
            onChange={e => setCh(e.target.value)}
          >
            {!choices.includes(ch) && <option value="">Choose a channel</option>}
            {choices.map(id => (
              <option key={id} value={id}>
                {roomName(place, id)}
              </option>
            ))}
          </Select>
        </Grid>
        {kind === 'external' && (
          <TextField
            label="Location"
            placeholder="Where to meet"
            required
            value={location}
            onChange={e => setLocation(e.target.value)}
          />
        )}
        <Stack gap="xs">
          <Row gap="md" align="stretch" wrap>
            <DateField start value={starts} set={setStarts} />
            <DateField optional={kind === 'stage'} value={ends} set={setEnd} />
          </Row>
          <Note>
            Local time{zone && ` (${zone})`}.{' '}
            {kind === 'stage'
              ? 'A moderator must start the stage within two hours of the scheduled time.'
              : 'This event starts and ends automatically.'}
          </Note>
        </Stack>
        {allowRepeat && (
          <Stack gap="xs">
            <Grid cols={repeat ? { base: 1, sm: 2 } : 1} gap="md">
              <Select
                label="Repeat"
                value={repeat}
                onChange={e =>
                  setRepeat(repeats.find(([value]) => value === e.target.value)?.[0] ?? '')
                }
              >
                {repeats.map(([value, label]) => (
                  <option key={value} value={value}>
                    {label}
                  </option>
                ))}
              </Select>
              {repeat && (
                <Select
                  label="Total events"
                  value={count}
                  onChange={e => setCount(Number(e.target.value))}
                >
                  {Array.from({ length: 11 }, (_, i) => (
                    <option key={i + 2} value={i + 2}>
                      {i + 2}
                    </option>
                  ))}
                </Select>
              )}
            </Grid>
            {repeat && <Note>Each event can be edited or cancelled separately.</Note>}
          </Stack>
        )}
        <TextArea
          label="Description (optional)"
          rows={3}
          value={description}
          onChange={e => setDescription(e.target.value)}
        />
      </Stack>
      <FieldError message={error} />
      <DialogActions onCancel={() => done()} busy={busy} wrap>
        <Button variant="filled" type="submit" disabled={!choices.includes(ch)} busy={busy}>
          {event ? 'Save changes' : repeat ? `Schedule ${count} events` : 'Schedule event'}
        </Button>
      </DialogActions>
    </Stack>
  )
}
