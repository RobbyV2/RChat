'use client'

import { useState, useSyncExternalStore } from 'react'
import { CalendarPlus, Users } from 'lucide-react'
import { useLive } from '../../lib/place/react'
import { ask, ops } from '../../lib/asks'
import { useNow } from '../../lib/passwords'
import { errorText } from '../../lib/slices/ctx'
import { time } from '../../lib/platform/time'
import { channelCan } from '../../lib/selectors'
import { eventProblem, type ScheduledStage } from '../../lib/room_events'
import { localInput, localTimes, whenTitle } from '../../lib/scheduled'
import {
  changeEvent,
  eventRequest,
  joinedRoom,
  joinEventRoom,
  openRoom,
  roomEvents,
  roomName,
  saveEvent,
  upcoming,
  type EventPlace,
} from '../../lib/place/room_events'
import { looksAt } from '../../lib/place/looks'
import type { UserRef } from '../../lib/types'
import { Button, CheckRow, Select, TextArea, TextField } from '../controls'
import { Name } from '../name'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Dialog, DialogActions, Masked } from '../ui'
import { EventTime, EventTitle, NotifyMe } from './room_event_card'
import { EventStage } from './room_event_stage'

type Props = { place: EventPlace; channel?: string }

type LocalTime = { text: string; choice?: number }
function inputTime(seconds: number | null): LocalTime {
  return seconds === null
    ? { text: '' }
    : { text: localInput(seconds * 1000, seconds % 60 !== 0), choice: seconds * 1000 }
}
function seconds(value: LocalTime) {
  const options = localTimes(value.text)
  if (options.length === 1) return options[0] / 1000
  return value.choice && options.includes(value.choice) ? value.choice / 1000 : NaN
}
function DateField({
  start,
  value,
  set,
}: {
  start?: boolean
  value: LocalTime
  set: (v: LocalTime) => void
}) {
  const options = localTimes(value.text)
  return (
    <Stack gap="xs">
      <TextField
        label={start ? 'Starts' : 'Ends (optional)'}
        type="datetime-local"
        step={1}
        required={start}
        value={value.text}
        onChange={e => set({ text: e.target.value })}
      />
      {options.length > 1 && (
        <Select
          label="This time occurs twice. Choose one."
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

function EventForm({
  place,
  channel,
  event,
  done,
}: Props & { event?: ScheduledStage; done: () => void }) {
  const { manageable } = useLive(roomEvents(place).state)
  const [ch, setCh] = useState<string>(
    event?.channel ?? (channel && manageable.includes(channel) ? channel : (manageable[0] ?? ''))
  )
  const [title, setTitle] = useState(event?.title ?? '')
  const [description, setDescription] = useState(event?.description ?? '')
  const [starts, setStarts] = useState(() =>
    inputTime(event?.starts_at ?? (Math.ceil(time().now() / 900000) + 4) * 900)
  )
  const [ends, setEnds] = useState(() => inputTime(event?.ends_at ?? null))
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const submit = async () => {
    if (busy) return
    const details = {
      title: title.trim(),
      description,
      starts_at: seconds(starts),
      ends_at: ends.text ? seconds(ends) : null,
    }
    const problem = eventProblem(details, Math.floor(time().now() / 1000), event?.starts_at)
    if (problem) {
      setError(problem)
      return
    }
    setBusy(true)
    try {
      await saveEvent(place, ch, details, event?.id)
      done()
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
      onSubmit={e => {
        e.preventDefault()
        void submit()
      }}
    >
      <Select
        label="Room"
        value={ch}
        disabled={!!event || !!channel || busy}
        onChange={e => setCh(e.target.value)}
      >
        {manageable.map(id => (
          <option key={id} value={id}>
            {roomName(place, id)}
          </option>
        ))}
      </Select>
      <TextField
        label="Event title"
        required
        autoFocus
        value={title}
        onChange={e => setTitle(e.target.value)}
      />
      <TextArea
        label="Description (optional)"
        rows={3}
        value={description}
        onChange={e => setDescription(e.target.value)}
      />
      <DateField start value={starts} set={setStarts} />
      <DateField value={ends} set={setEnds} />
      <p className="text-xs text-on-surface-variant">
        Times are local to you. A moderator starts the stage. Unstarted events expire after two
        hours.
      </p>
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
      <DialogActions onCancel={done} busy={busy}>
        <Button variant="filled" type="submit" disabled={!manageable.includes(ch)} busy={busy}>
          {event ? 'Save changes' : 'Schedule event'}
        </Button>
      </DialogActions>
    </Stack>
  )
}

function Guests({ place, id }: { place: EventPlace; id: string }) {
  const [users, setUsers] = useState<UserRef[]>([])
  const [cursor, setCursor] = useState<string | null | undefined>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const more = async () => {
    setBusy(true)
    try {
      const page = await eventRequest(
        place,
        ask.call(ops.interested, { path: { id: Number(id) }, query: { cursor } })
      )
      setUsers(before => [...before, ...page.users])
      setCursor(page.next)
      setError('')
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Stack gap="xs" align="start">
      {users.map(person => (
        <Name key={person.username} of={looksAt(place).of(person).get().name} withUsername />
      ))}
      {cursor === null && !users.length && (
        <p className="text-sm">Nobody has asked for a reminder.</p>
      )}
      {cursor !== null && (
        <Button icon={Users} busy={busy} onClick={() => void more()}>
          {cursor ? 'Show more' : 'Who’s interested'}
        </Button>
      )}
      {error && (
        <p role="alert" className="text-error">
          {error}
        </p>
      )}
    </Stack>
  )
}

function EventRow({
  place,
  event,
  now,
  edit,
}: {
  place: EventPlace
  event: ScheduledStage
  now: number
  edit: () => void
}) {
  const { account } = place
  const [busy, setBusy] = useState(false)
  const [confirm, setConfirm] = useState(false)
  const [notify, setNotify] = useState<'interested' | 'none' | 'everyone'>('interested')
  const [error, setError] = useState('')
  const joined = useSyncExternalStore(
    place.kind === 'p2pRoom' ? place.app.useP2p.subscribe : account.store.subscribe,
    () => joinedRoom(place, event.channel),
    () => joinedRoom(place, event.channel)
  )
  const mayAnnounce = () => {
    const s = account.store.getState()
    return (
      place.kind === 'hostedServer' &&
      event.canManage &&
      joined &&
      s.settings.mention_everyone !== false &&
      channelCan(s, place.server, Number(event.channel)).mention
    )
  }
  const everyone = useSyncExternalStore(account.store.subscribe, mayAnnounce, mayAnnounce)
  const act = async (action: 'start' | 'end' | 'cancel' | 'join') => {
    const dialog = account.store.getState().activeDialog
    setBusy(true)
    setError('')
    try {
      if (action === 'join') {
        if (!(await joinEventRoom(place, event.channel))) return
      } else {
        await changeEvent(
          place,
          event,
          action,
          notify === 'everyone' && !everyone ? 'interested' : notify
        )
      }
      if (
        (action === 'start' || (action === 'join' && event.status === 'live')) &&
        account.store.getState().activeDialog === dialog
      ) {
        account.store.getState().closeDialog()
        await openRoom(place, event.channel)
      }
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Surface tone="high" radius="lg" pad="md" gap="sm">
      <Row gap="sm" wrap>
        <Stack gap="2xs" place="flex-1 min-w-0">
          <EventTitle event={event} />
          <Covered what="channel" look="text-sm">
            <Masked text={roomName(place, event.channel) ?? 'Room'} />
          </Covered>
          <EventTime event={event} now={now} />
        </Stack>
        <NotifyMe place={place} event={event} />
      </Row>
      {event.description && (
        <Covered as="p" what="preview" look="whitespace-pre-wrap break-words text-sm">
          <Masked text={event.description} />
        </Covered>
      )}
      {event.status === 'live' && place.kind === 'hostedServer' && (
        <EventStage place={place} event={event} details />
      )}
      {event.canManage &&
        event.status === 'scheduled' &&
        !confirm &&
        joined &&
        place.kind === 'hostedServer' &&
        (everyone ? (
          <Select
            label="Start notification"
            disabled={busy}
            value={notify}
            onChange={e => setNotify(e.target.value as typeof notify)}
          >
            <option value="interested">Alert interested members when the stage starts</option>
            <option value="everyone">Announce to @everyone</option>
            <option value="none">Start quietly</option>
          </Select>
        ) : (
          <CheckRow
            label="Alert interested members when the stage starts"
            checked={notify !== 'none'}
            disabled={busy}
            onChange={checked => setNotify(checked ? 'interested' : 'none')}
          />
        ))}
      <Row gap="xs" wrap>
        <Button
          onClick={() => {
            account.store.getState().closeDialog()
            void openRoom(place, event.channel)
          }}
        >
          Open room
        </Button>
        {!joined && (event.canManage || event.status === 'live') && !confirm && (
          <Button variant="tonal" busy={busy} onClick={() => void act('join')}>
            Join room
          </Button>
        )}
        {event.canManage &&
          (confirm && event.status === 'scheduled' ? (
            <>
              <Button onClick={() => setConfirm(false)}>Keep event</Button>
              <Button variant="filled-danger" busy={busy} onClick={() => void act('cancel')}>
                Confirm cancellation
              </Button>
            </>
          ) : (
            <>
              {joined &&
                (event.status === 'live' ? (
                  <Button variant="danger" busy={busy} onClick={() => void act('end')}>
                    End event
                  </Button>
                ) : (
                  <Button variant="filled" busy={busy} onClick={() => void act('start')}>
                    Start this event
                  </Button>
                ))}
              {event.status === 'scheduled' && (
                <>
                  <Button disabled={busy} onClick={edit}>
                    Edit event
                  </Button>
                  <Button variant="danger" disabled={busy} onClick={() => setConfirm(true)}>
                    Cancel event
                  </Button>
                </>
              )}
            </>
          ))}
      </Row>
      {event.canManage && place.kind === 'hostedServer' && !!event.interested && (
        <Guests place={place} id={event.id} />
      )}
      {error && (
        <p role="alert" className="text-sm text-error">
          {error}
        </p>
      )}
    </Surface>
  )
}

export function RoomEventsDialog({ place, channel }: Props) {
  const page = useLive(roomEvents(place).state)
  const [editing, setEditing] = useState<ScheduledStage | 'new' | null>(null)
  const now = useNow(15000)
  const events = upcoming(page, now, channel)
  const close = () => place.account.store.getState().closeDialog()
  const done = () => setEditing(null)
  const mayCreate = channel ? page.manageable.includes(channel) : page.manageable.length > 0
  const form =
    editing === 'new'
      ? mayCreate && editing
      : editing &&
        page.manageable.includes(editing.channel) &&
        events.find(
          e =>
            e.id === editing.id &&
            e.channel === editing.channel &&
            e.status === 'scheduled' &&
            e.canManage
        )
  return (
    <Dialog
      title={form === 'new' ? 'Schedule event' : form ? 'Edit event' : 'Events'}
      onClose={close}
    >
      {form ? (
        <EventForm
          place={place}
          channel={channel}
          event={form === 'new' ? undefined : form}
          done={done}
        />
      ) : (
        <Stack gap="md">
          {place.kind === 'p2pRoom' && (
            <p className="text-sm text-on-surface-variant">
              Reminders stay on this device and appear while P2P is running.
            </p>
          )}
          {mayCreate && (
            <Button
              variant="filled"
              place="self-start"
              icon={CalendarPlus}
              onClick={() => setEditing('new')}
            >
              Schedule event
            </Button>
          )}
          {page.error ? (
            <Row gap="sm">
              <p role="alert" className="text-error">
                {page.error}
              </p>
              <Button onClick={() => void roomEvents(place).refresh()}>Retry</Button>
            </Row>
          ) : (
            !events.length && (
              <p role="status">{page.busy ? 'Loading events…' : 'No upcoming events.'}</p>
            )
          )}
          {events.map(event => (
            <EventRow
              key={event.channel + '/' + event.id + '/' + event.status}
              place={place}
              event={event}
              now={now}
              edit={() => setEditing(event)}
            />
          ))}
          {channel && (
            <Button
              onClick={() =>
                place.account.store.getState().openDialog({ kind: 'room_events', place })
              }
            >
              All server events
            </Button>
          )}
        </Stack>
      )}
    </Dialog>
  )
}
