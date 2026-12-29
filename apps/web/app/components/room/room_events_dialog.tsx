'use client'

import { useId, useLayoutEffect, useRef, useState, useSyncExternalStore, type Ref } from 'react'
import { CalendarPlus, Ellipsis, Users } from 'lucide-react'
import { useLive } from '../../lib/place/react'
import { ask, ops } from '../../lib/asks'
import { errorText } from '../../lib/slices/ctx'
import { channelCan } from '../../lib/selectors'
import {
  eventKind,
  eventKindLabel,
  statusAt,
  type EventKind,
  type ScheduledStage,
} from '../../lib/room_events'
import {
  changeEvent,
  eventRequest,
  joinedRoom,
  joinEventRoom,
  openRoom,
  roomEvents,
  roomName,
  upcoming,
  type EventPlace,
} from '../../lib/place/room_events'
import { looksAt } from '../../lib/place/looks'
import type { UserRef } from '../../lib/types'
import { Button, CheckRow, IconButton, Select } from '../controls'
import { Name } from '../name'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Dialog, FieldError, Masked, Note } from '../ui'
import { EventActions } from './event_actions'
import { EventForm } from './room_event_form'
import { EventTime, EventTitle, NotifyMe, useEventNow } from './room_event_card'
import { EventStage } from './room_event_stage'

type Props = { place: EventPlace; channel?: string; eventId?: string }

// A peer event id is scoped to its channel.
const rowKey = (event: ScheduledStage) => event.channel + '/' + event.id

function Guests({ place, id }: { place: EventPlace; id: string }) {
  const [users, setUsers] = useState<UserRef[]>([])
  const [cursor, setCursor] = useState<string | null | undefined>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const more = async () => {
    if (busy) return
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
        <Name
          key={person.username}
          of={looksAt(place).of(person).get().name}
          withUsername
          fit="line"
          place="max-w-full min-w-0"
          look="truncate"
        />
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
  linked,
  opener,
}: {
  place: EventPlace
  event: ScheduledStage
  now: number
  edit: () => void
  linked?: Ref<HTMLElement>
  opener?: Ref<HTMLButtonElement>
}) {
  const { account } = place
  const title = useId()
  const controls = useId()
  const [manage, setManage] = useState(false)
  const kind = eventKind(event)
  const stage = kind === 'stage'
  const room = stage || kind === 'voice'
  const live = statusAt(event, now) === 'live'
  const attendees = event.canManage && place.kind === 'hostedServer' && !!event.interested
  const [busy, setBusy] = useState(false)
  const [confirm, setConfirm] = useState(false)
  const [notify, setNotify] = useState<'interested' | 'none' | 'everyone'>('interested')
  const [error, setError] = useState('')
  const joined = useSyncExternalStore(
    place.kind === 'p2pRoom' ? place.app.useP2p.subscribe : account.store.subscribe,
    () => room && joinedRoom(place, event.channel),
    () => room && joinedRoom(place, event.channel)
  )
  const canStart = event.canManage && !live && !confirm && (!stage || joined)
  const canEnd = event.canManage && live && (!stage || joined)
  const canManage = event.canManage && (!live || attendees)
  const mayAnnounce = () => {
    const s = account.store.getState()
    return (
      stage &&
      place.kind === 'hostedServer' &&
      event.canManage &&
      joined &&
      s.settings.mention_everyone !== false &&
      channelCan(s, place.server, Number(event.channel)).mention
    )
  }
  const everyone = useSyncExternalStore(account.store.subscribe, mayAnnounce, mayAnnounce)
  const act = async (action: 'start' | 'end' | 'cancel' | 'join') => {
    if (busy) return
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
        ((action === 'start' && stage) || (action === 'join' && live)) &&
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
    <Surface
      as="article"
      aria-labelledby={title}
      ref={linked}
      tabIndex={linked ? -1 : undefined}
      tone="base"
      radius="lg"
      pad="md"
      gap="sm"
      look={linked ? 'ring-2 ring-primary' : undefined}
    >
      <Row gap="sm" wrap>
        <Stack gap="2xs" place="grow basis-48">
          <h4 id={title} className="text-base font-semibold wrap-anywhere">
            <EventTitle event={event} />
          </h4>
          <Covered what="channel" look="text-sm wrap-anywhere">
            <Masked text={roomName(place, event.channel) ?? (room ? 'Room' : 'Channel')} />
          </Covered>
          <EventTime event={event} now={now} />
        </Stack>
        <NotifyMe place={place} event={event} now={now} />
      </Row>
      {event.description && (
        <Covered as="p" what="preview" dir="auto" look="whitespace-pre-wrap wrap-anywhere text-sm">
          <Masked text={event.description} />
        </Covered>
      )}
      {stage && live && place.kind === 'hostedServer' && (
        <EventStage place={place} event={event} details />
      )}
      {stage &&
        canStart &&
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
      <Row gap="2xs" wrap>
        <Button
          onClick={() => {
            account.store.getState().closeDialog()
            void openRoom(place, event.channel)
          }}
        >
          {room ? 'Open room' : 'Open channel'}
        </Button>
        {!joined && room && (live || (stage && event.canManage)) && !confirm && (
          <Button variant="tonal" disabled={busy} onClick={() => void act('join')}>
            Join room
          </Button>
        )}
        {canStart && (
          <Button variant="filled" disabled={busy} onClick={() => void act('start')}>
            {stage ? 'Start this event' : 'Start now'}
          </Button>
        )}
        {canEnd && (
          <Button variant="danger" disabled={busy} onClick={() => void act('end')}>
            End event
          </Button>
        )}
        <EventActions place={place} event={event} />
        {canManage && (
          <IconButton
            ref={opener}
            label="Manage event"
            icon={Ellipsis}
            size="sm"
            aria-expanded={manage}
            aria-controls={controls}
            disabled={busy}
            onClick={() => {
              setManage(!manage)
              setConfirm(false)
            }}
          />
        )}
      </Row>
      {canManage && (
        <div hidden={!manage} id={controls}>
          <Stack gap="sm">
            {!live && (
              <Row gap="xs" wrap>
                {confirm ? (
                  <>
                    <Button disabled={busy} onClick={() => setConfirm(false)}>
                      Keep event
                    </Button>
                    <Button variant="filled-danger" busy={busy} onClick={() => void act('cancel')}>
                      Confirm cancellation
                    </Button>
                  </>
                ) : (
                  <>
                    <Button disabled={busy} onClick={edit}>
                      Edit event
                    </Button>
                    <Button variant="danger" disabled={busy} onClick={() => setConfirm(true)}>
                      Cancel event
                    </Button>
                  </>
                )}
              </Row>
            )}
            {attendees && <Guests key={event.interested} place={place} id={event.id} />}
          </Stack>
        </div>
      )}
      <FieldError message={error} />
    </Surface>
  )
}

export function RoomEventsDialog({ place, channel, eventId }: Props) {
  const page = useLive(roomEvents(place).state)
  const [editor, setEditor] = useState<{ key: string; open: boolean }>()
  const opener = useRef<HTMLButtonElement>(null)
  const [filter, setFilter] = useState<EventKind | 'all'>('all')
  const link = useRef<HTMLElement>(null)
  const focused = useRef<string | null>(null)
  const now = useEventNow(page.events, channel)
  const events = upcoming(page, now, channel)
  const close = () => place.account.store.getState().closeDialog()
  const edit = (key: string) => setEditor({ key, open: true })
  const done = (created?: EventKind) => {
    if (created && filter !== 'all' && filter !== created)
      setFilter(current => (current === filter ? 'all' : current))
    // A save can finish after Escape and a second click on Schedule event.
    setEditor(current => (current && current === editor ? { ...current, open: false } : current))
  }
  const mayCreate = channel ? page.manageable.includes(channel) : page.manageable.length > 0
  const editing = editor?.open && editor.key
  const form =
    editing === 'new'
      ? mayCreate && editing
      : editing &&
        events.find(
          e =>
            rowKey(e) === editing &&
            page.manageable.includes(e.channel) &&
            e.status === 'scheduled' &&
            e.canManage
        )
  if (editing && !form) setEditor(undefined)
  const kinds = [...new Set(events.map(eventKind))]
  const filterable = events.length > 5 && kinds.length > 1
  const selected = filterable && filter !== 'all' && kinds.includes(filter) ? filter : 'all'
  const shown = events.filter(e => selected === 'all' || eventKind(e) === selected)
  const requested = eventId && events.find(e => e.id === eventId)
  // Editing replaces the list inside the same dialog. Return to the event that opened it.
  useLayoutEffect(() => {
    if (!form) opener.current?.focus()
  }, [form])
  // A link can arrive before its page. Focus it once, never on a background refresh.
  useLayoutEffect(() => {
    if (!eventId) {
      focused.current = null
      return
    }
    if (!requested || form || focused.current === eventId) return
    const node = link.current
    if (!node) {
      setFilter('all')
      return
    }
    focused.current = eventId
    node.focus({ preventScroll: true })
    node.scrollIntoView({ block: 'nearest' })
  }, [requested, eventId, form, selected])

  return (
    <Dialog
      title={form === 'new' ? 'Schedule event' : form ? 'Edit event' : 'Events'}
      full
      size="lg"
      onClose={close}
      onEscape={form ? done : close}
    >
      {form ? (
        <EventForm
          key={page.timed ? 'timed' : 'stage'}
          place={place}
          channel={channel}
          manageable={page.manageable}
          timed={page.timed}
          event={form === 'new' ? undefined : form}
          done={done}
        />
      ) : (
        <Stack gap="md">
          {(mayCreate || channel || filterable) && (
            <Row gap="sm" wrap>
              {mayCreate && (
                <Button
                  ref={editor?.key === 'new' ? opener : undefined}
                  size="md"
                  variant="filled"
                  icon={CalendarPlus}
                  onClick={() => edit('new')}
                >
                  Schedule event
                </Button>
              )}
              {channel && (
                <Button
                  size="md"
                  onClick={() =>
                    place.account.store.getState().openDialog({ kind: 'room_events', place })
                  }
                >
                  All server events
                </Button>
              )}
              {filterable && (
                <Select
                  label="Filter events"
                  labelShown={false}
                  value={selected}
                  place="ml-auto"
                  maxWidth={48}
                  onChange={e => setFilter(kinds.find(k => k === e.target.value) ?? 'all')}
                >
                  <option value="all">All event types</option>
                  {kinds.map(kind => (
                    <option key={kind} value={kind}>
                      {eventKindLabel({ kind })}
                    </option>
                  ))}
                </Select>
              )}
            </Row>
          )}
          {place.kind === 'p2pRoom' && (
            <Note>Reminders stay on this device and appear while P2P is running.</Note>
          )}
          {page.error ? (
            <Row gap="sm" wrap>
              <p role="alert" className="text-error wrap-anywhere">
                {page.error}
              </p>
              <Button onClick={() => void roomEvents(place).refresh()}>Retry</Button>
            </Row>
          ) : eventId && page.ready && !requested ? (
            <p role="status">This event is no longer available.</p>
          ) : (
            !events.length && (
              <p role="status">
                {page.busy || !page.ready ? 'Loading events…' : 'No upcoming events.'}
              </p>
            )
          )}
          {(['live', 'scheduled'] as const).map(status => {
            const rows = shown.filter(e => e.status === status)
            if (!rows.length) return null
            const label = status === 'live' ? 'Live now' : 'Upcoming'
            return (
              <Stack as="section" key={status} gap="sm" aria-label={label}>
                <h3 className="text-sm font-semibold">{label}</h3>
                {rows.map(event => (
                  <EventRow
                    key={rowKey(event)}
                    place={place}
                    event={event}
                    linked={event === requested ? link : undefined}
                    opener={editor?.key === rowKey(event) ? opener : undefined}
                    now={now}
                    edit={() => edit(rowKey(event))}
                  />
                ))}
              </Stack>
            )
          })}
        </Stack>
      )}
    </Dialog>
  )
}
