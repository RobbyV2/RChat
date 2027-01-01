'use client'
import { Covered } from './covered'
import { OwnLoadNotice } from './own_load'

// Send later and scheduled messages, the same for hosted and P2P places: the composers' Send
// button and chip, the lists, the date and time picker, the account-wide view and the prompt
// for P2P messages that were due while the app was closed.

import { Name } from './name'
import { personCalled, serverCalled, notAName, labelWith, unnamed, type Said } from '../lib/names'
import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type RefObject,
} from 'react'
import { CalendarClock, Pencil, Play, RotateCcw, SendHorizontal, Trash2 } from 'lucide-react'
import { useAccount, useClock } from '../lib/client/react'
import { useP2p, useP2pApp } from '../lib/client/p2p_react'
import type { AccountSession } from '../lib/client/session'
import type { Compose } from '../lib/place/composer'
import { actionPress, openActionMenu, openChoiceMenu } from '../lib/actions/menu'
import { registerAppActions } from '../lib/actions'
import { setOpenComposer } from '../lib/actions/scheduled'
import { laterKey } from '../lib/keys'
import { limitsOf } from '../lib/instance_limits'
import { LIMITS as P2P_LIMITS } from '../lib/p2p/content'
import { previewText } from '../lib/invite'
import {
  BLOCKED,
  chipText,
  chipTitle,
  type ComposerDraft,
  countsFor,
  initialPickTime,
  isUnsent,
  localInput,
  localTimes,
  NOWHERE,
  PICK_MIN_MS,
  pickProblem,
  SCHEDULE_MAX_MS,
  type ScheduledItem,
  type ScheduledLabel,
  type ScheduledOps,
  type ScheduledRow,
  type ScheduledSide,
  sortItems,
  stateText,
  summaryOf,
  whenText,
  whenTitle,
} from '../lib/scheduled'
import { useStore } from '../lib/store'
import type { Target } from '../lib/actions/types'
import { longPress, useMedia } from './context_menu'
import { MessageEditor } from './message_editor'
import type { EditBinding } from '../lib/place/row_acts'
import { Badge, Button, IconButton, SectionHeading } from './controls'
import { Row, Stack, Surface } from './layout'
import { EmptyState } from './layout/panel_list'
import { Chips, Dialog, DialogActions, FieldError, fieldCls, Masked } from './ui'
import { ViewActorTag } from './view_actor'

const deliveryNote = (side: ScheduledSide) =>
  side === 'device'
    ? 'Sends from this device. Keep the app open then.'
    : "Sends even if you're offline."

// The Send later menu at the Send button.
export const openLaterMenu = (
  anchor: Element | { x: number; y: number } | null,
  now: () => ComposerDraft | null,
  acct: AccountSession,
  owner?: string
) => {
  const draft = now()
  if (!draft) return
  registerAppActions()
  const point =
    anchor && 'getBoundingClientRect' in anchor ? anchor.getBoundingClientRect() : anchor
  openActionMenu(
    point?.x ?? 0,
    point?.y ?? 0,
    { kind: 'composer', now },
    {
      owner,
      header: (
        <Stack gap="2xs">
          <span className="text-sm font-medium">Send later</span>
          {!draft.blocked && (
            <span className="text-xs text-on-surface-variant">{deliveryNote(draft.side)}</span>
          )}
        </Stack>
      ),
    },
    acct
  )
}

// Send later at a composer: the draft its menu and the palette read, the Send button the menu
// opens at, and the menu key.
export const useSendLater = (
  read: () => ComposerDraft | null,
  compose: Compose,
  key: string | null
) => {
  const acct = useAccount()
  const menuOwner = useId()
  // A menu can outlive the field it opened on. Never let it read a new destination's draft.
  const current = useRef<{ scope: object; read: typeof read } | null>(null)
  const session = acct.lifetime.sessionMark()
  const scope = useMemo(() => ({ compose, key, session }), [compose, key, session])
  useLayoutEffect(() => {
    current.current = { scope, read }
    return () => {
      current.current = null
    }
  }, [scope, read])
  const draft = useMemo(
    () => () =>
      current.current?.scope === scope &&
      !scope.session.aborted &&
      scope.compose.state.get().key === scope.key
        ? current.current.read()
        : null,
    [scope]
  )
  const button = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    const off = setOpenComposer(acct, draft)
    return () => {
      off()
      const state = acct.store.getState()
      if (state.contextMenu?.owner === menuOwner) state.closeContextMenu()
    }
  }, [acct, draft, menuOwner])
  return useMemo(
    () => ({
      draft,
      button,
      menuOwner,
      focused: () => {
        setOpenComposer(acct, draft)
      },
      key: (e: KeyboardEvent<HTMLTextAreaElement>) => {
        if (!laterKey(e)) return false
        e.preventDefault()
        openLaterMenu(button.current ?? e.currentTarget, draft, acct, menuOwner)
        return true
      },
    }),
    [acct, draft, menuOwner]
  )
}

// The composers' Send button: a click sends, right-click, long-press and the menu key open Send
// later. While it can't send (`disabled`) it stays reachable, so Send later still opens.
export function SendButton<const L extends string>({
  title,
  disabled,
  onSend,
  draft,
  showLater = false,
  buttonRef,
  menuOwner,
}: {
  title: Said<L>
  disabled: boolean
  onSend: () => void
  draft: () => ComposerDraft | null
  showLater?: boolean
  buttonRef?: RefObject<HTMLButtonElement | null>
  menuOwner?: string
}) {
  const acct = useAccount()
  const fine = useMedia('(pointer: fine)')
  const id = useId()
  const owner = menuOwner ?? id
  const open = useStore(s => s.contextMenu?.owner === owner)
  const press = longPress((x, y) => openLaterMenu({ x, y }, draft, acct, owner))
  const openByArrow = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!showLater || e.key !== 'ArrowDown' || e.altKey || e.ctrlKey || e.metaKey) return
    e.preventDefault()
    openLaterMenu(e.currentTarget, draft, acct, owner)
  }
  return (
    <Row gap="none" place="ml-auto shrink-0" role="group" aria-label="Send options">
      {showLater && (
        <IconButton
          icon={CalendarClock}
          label="Send later"
          tone={open ? 'primary' : 'plain'}
          aria-haspopup="menu"
          aria-expanded={open}
          aria-keyshortcuts="Control+Shift+Enter Meta+Shift+Enter"
          data-send-later
          onClick={e => openLaterMenu(e.currentTarget, draft, acct, owner)}
          onKeyDown={openByArrow}
          {...press}
        />
      )}
      <IconButton
        ref={buttonRef}
        icon={SendHorizontal}
        label="Send"
        tooltip={
          fine && showLater ? labelWith`${unnamed(title)} (right-click to send later)` : title
        }
        tone="filled"
        aria-haspopup="menu"
        data-send-button
        aria-expanded={showLater ? open : undefined}
        aria-keyshortcuts={showLater ? 'Control+Shift+Enter Meta+Shift+Enter ArrowDown' : undefined}
        onKeyDown={openByArrow}
        aria-disabled={disabled || undefined}
        onClick={disabled ? undefined : onSend}
        {...press}
      />
    </Row>
  )
}

// The ops of this account's hosted rows.
export const useHostedOps = (): ScheduledOps => {
  const max = useStore(s => limitsOf(s.instance).message_chars)
  const edit = useStore(s => s.editScheduled)
  const removeReply = useStore(s => s.removeScheduledReply)
  const reschedule = useStore(s => s.rescheduleScheduled)
  const sendNow = useStore(s => s.sendScheduledNow)
  const resume = useStore(s => s.resumeScheduled)
  const remove = useStore(s => s.deleteScheduled)
  return useMemo(
    () => ({ side: 'hosted', max, edit, removeReply, reschedule, sendNow, resume, remove }),
    [max, edit, removeReply, reschedule, sendNow, resume, remove]
  )
}

// The ops of this identity's device rows; null without P2P here.
export const useDeviceOps = (): ScheduledOps | null => {
  const identity = useP2pApp()
  return useMemo(() => {
    const p = identity?.p2pScheduled
    if (!p) return null
    return {
      side: 'device',
      max: P2P_LIMITS.body,
      edit: p.edit,
      removeReply: p.removeReply,
      reschedule: p.reschedule,
      sendNow: p.sendNow,
      resume: p.resume,
      remove: p.remove,
    }
  }, [identity])
}

export const useHostedItems = () => {
  const items = useStore(s => s.scheduled.items)
  return useMemo(() => Object.values(items), [items])
}

export const useDeviceItems = (): ScheduledItem[] => useP2p(s => s.scheduled)

// "2 scheduled, 1 not sent" above a composer, opening the place's list.
export function ScheduledChip({
  place,
  items,
  ops,
}: {
  place: string
  items: ScheduledItem[]
  ops: ScheduledOps | null
}) {
  const [open, setOpen] = useState(false)
  const counts = countsFor(items, place)
  const text = chipText(counts)
  const here = useMemo(() => items.filter(i => i.place === place), [items, place])
  if (!text && !open) return null
  const label = notAName(chipTitle(counts))
  return (
    <>
      {text && (
        <Row gap="none" justify="end">
          <Button
            variant={counts.unsent ? 'danger' : 'tonal'}
            icon={CalendarClock}
            title={label}
            data-scheduled-chip
            onClick={() => setOpen(true)}
          >
            {text}
          </Button>
        </Row>
      )}
      {open && ops && (
        <Dialog title="Scheduled here" onClose={() => setOpen(false)}>
          <ScheduledList items={here} ops={ops} />
        </Dialog>
      )}
    </>
  )
}

function PlaceLine({ label }: { label: ScheduledLabel | null }) {
  if (!label) return <span>{NOWHERE}</span>
  if (label.person) return <Name of={personCalled(label.person, label.by)} />
  const channel = label.channel ? (
    <Covered what="channel">
      #<Masked text={label.channel} />
    </Covered>
  ) : null
  if (label.thread) return <span>Thread in {channel ?? 'a channel'}</span>
  return (
    <span>
      {channel}
      {label.server && (
        <>
          {' · '}
          <Name of={serverCalled(label.server)} />
        </>
      )}
    </span>
  )
}

function ScheduledEditor({
  item,
  ops,
  close,
  setError,
}: {
  item: ScheduledItem
  ops: ScheduledOps
  close: () => void
  setError: (error: string | null) => void
}) {
  const [text, setText] = useState(item.body)
  const session = useAccount().lifetime.sessionMark()
  const pending = useRef<Promise<string | null> | null>(null)
  useLayoutEffect(
    () => () => {
      pending.current = null
    },
    [text, session]
  )
  const binding: EditBinding = {
    max: ops.max,
    text,
    listKey: `scheduled:${item.key}`,
    focus: 1,
    getText: () => text,
    setText,
    save: () => {
      if (pending.current || (!text.trim() && !item.files.length && !item.embeds?.length)) return
      const save = ops.edit(item.key, text)
      pending.current = save
      void save.then(error => {
        if (pending.current !== save || session.aborted) return
        pending.current = null
        setError(error)
        if (!error) close()
      })
    },
    cancel: close,
  }
  return <MessageEditor binding={binding} />
}

// One scheduled message: when, what, where (with `showPlace`), its state and its buttons.
function ScheduledRowView({
  item,
  ops,
  showPlace,
  editing,
  onEdit,
  onPick,
}: {
  item: ScheduledItem
  ops: ScheduledOps
  showPlace: boolean
  editing: boolean
  onEdit: (key: string | null) => void
  onPick: () => void
}) {
  const acct = useAccount()
  const [error, setError] = useState<string | null>(null)
  const clock = useClock()
  const [now] = useState(() => clock.now())
  const state = stateText(item)
  const row: ScheduledRow = {
    item,
    edit: () => onEdit(item.key),
    sendNow: async () => setError(await ops.sendNow(item.key)),
    resume: async () => setError(await ops.resume(item.key)),
    reschedule: async at => setError(await ops.reschedule(item.key, at)),
    pick: onPick,
    remove: async () => setError(await ops.remove(item.key)),
  }
  const session = acct.lifetime.sessionMark()
  const current = useRef<ScheduledRow | null>(null)
  useLayoutEffect(() => {
    current.current = row
    return () => {
      current.current = null
    }
  })
  const target: Target = {
    kind: 'scheduled',
    now: () =>
      !session.aborted && current.current?.item.key === item.key ? current.current : null,
  }
  const press = longPress((x, y) => {
    registerAppActions()
    openActionMenu(x, y, target, {}, acct)
  })
  const run = (id: string) => (e: React.MouseEvent) => {
    registerAppActions()
    actionPress(id, target, acct)?.(e.clientX, e.clientY)
  }
  const unsent = isUnsent(item)
  return (
    <Surface
      as="li"
      pad="sm"
      gap="2xs"
      tone="plain"
      data-scheduled-row={item.key}
      {...(editing ? {} : press)}
    >
      <Row gap="sm" lineGap="2xs" wrap>
        <span
          className="min-w-0 grow basis-32 text-sm font-medium tabular-nums wrap-anywhere"
          title={whenTitle(item.at)}
        >
          {whenText(item.at, now)}
        </span>
        {!editing && item.state !== 'sending' && (
          <Row gap="3xs" wrap justify="end" place="ml-auto max-w-full">
            {item.poll === null && (
              <IconButton icon={Pencil} label="Edit" size="sm" onClick={() => row.edit()} />
            )}
            {item.state === 'paused' ? (
              <IconButton icon={Play} label="Resume" size="sm" onClick={run('scheduled_resume')} />
            ) : (
              <IconButton
                icon={unsent ? RotateCcw : SendHorizontal}
                label={unsent ? 'Retry' : 'Send now'}
                size="sm"
                onClick={run('scheduled_send_now')}
              />
            )}
            <IconButton
              icon={CalendarClock}
              label="Reschedule"
              size="sm"
              onClick={e => {
                registerAppActions()
                openChoiceMenu(e.clientX, e.clientY, 'scheduled_reschedule', target, {}, acct)
              }}
            />
            <IconButton
              icon={Trash2}
              label="Delete"
              size="sm"
              tone="danger"
              onClick={run('scheduled_delete')}
            />
          </Row>
        )}
      </Row>
      {editing ? (
        <Stack gap="2xs" align="start">
          <ScheduledEditor item={item} ops={ops} close={() => onEdit(null)} setError={setError} />
          {item.reply && (
            <Button onClick={() => void ops.removeReply(item.key).then(setError)}>
              Remove reply
            </Button>
          )}
        </Stack>
      ) : (
        <p className="min-w-0 truncate text-sm text-on-surface-variant">
          <Masked text={previewText(summaryOf(item))} />
        </p>
      )}
      {showPlace && (
        <p className="min-w-0 truncate text-xs text-on-surface-variant">
          <PlaceLine label={item.label} />
        </p>
      )}
      {(state || item.reply) && (
        <p className={`text-xs wrap-anywhere ${unsent ? 'text-error' : 'text-on-surface-variant'}`}>
          {[state, item.reply && !unsent ? 'Replying to a message' : null]
            .filter(Boolean)
            .join(' · ')}
        </p>
      )}
      <FieldError message={error} />
    </Surface>
  )
}

// A list of scheduled messages: unsent first, then by time.
export function ScheduledList({
  items,
  ops,
  showPlace = false,
  focus,
}: {
  items: ScheduledItem[]
  ops: ScheduledOps
  showPlace?: boolean
  focus?: string
}) {
  const [editing, setEditing] = useState<string | null>(focus ?? null)
  const session = useAccount().lifetime.sessionMark()
  const [picking, setPicking] = useState<{
    key: string
    at: number
    session: AbortSignal
  } | null>(null)
  const sorted = useMemo(() => sortItems(items), [items])
  const selected =
    picking &&
    !session.aborted &&
    picking.session === session &&
    items.find(
      i =>
        i.key === picking.key && i.side === ops.side && i.at === picking.at && i.state !== 'sending'
    )
  useEffect(() => {
    if (picking && !selected) setPicking(null)
  }, [picking, selected])
  if (!sorted.length)
    return (
      <EmptyState contained icon={CalendarClock} title="Nothing scheduled" data-scheduled-empty>
        Choose Send later under Add to message or use the calendar next to Send. You can also
        right-click or long-press Send.
      </EmptyState>
    )
  return (
    <>
      <Stack as="ul" gap="2xs">
        {sorted.map(item => (
          <ScheduledRowView
            key={item.key}
            item={item}
            ops={ops}
            showPlace={showPlace}
            editing={editing === item.key}
            onEdit={setEditing}
            onPick={() => setPicking({ key: item.key, at: item.at, session })}
          />
        ))}
      </Stack>
      {selected && (
        <SendLaterDialog
          side={ops.side}
          previous={selected.at}
          onClose={() => setPicking(null)}
          onPick={async at => {
            if (session.aborted) return BLOCKED.changed
            const e = await ops.reschedule(selected.key, at)
            if (!e) setPicking(open => (open === picking ? null : open))
            return e
          }}
        />
      )}
    </>
  )
}

interface TimeChoice {
  previous?: number
  onPick: (at: number) => Promise<string | null>
  onClose: () => void
}

export function SendLaterDialog({ side, ...props }: TimeChoice & { side: ScheduledSide }) {
  return (
    <PickTimeDialog
      {...props}
      title={props.previous === undefined ? 'Send later' : 'Reschedule'}
      confirm={props.previous === undefined ? 'Schedule' : 'Reschedule'}
      note={deliveryNote(side)}
      verb="Sends"
    />
  )
}

// Scheduled messages and Letter reminders use the same local-time and DST checks.
export function PickTimeDialog({
  title,
  confirm,
  note,
  verb,
  previous,
  onPick,
  onClose,
}: TimeChoice & { title: string; confirm: string; note: string; verb: string }) {
  const clock = useClock()
  const [now, setNow] = useState(() => clock.now())
  const [{ value, choice }, select] = useState<{ value: string; choice: number | null }>(() => {
    const at = initialPickTime(now, previous)
    return { value: localInput(at), choice: at }
  })
  const [refused, setRefused] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  useEffect(() => clock.every(30_000, () => setNow(clock.now())), [clock])
  const times = localTimes(value)
  const repeated = times.length > 1
  const at = choice !== null && times.includes(choice) ? choice : (times[0] ?? null)
  const problem =
    at === null
      ? value
        ? 'That time does not exist here. Choose another time.'
        : 'Pick a date and time'
      : pickProblem(at, now)
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone
  const submit = async () => {
    if (at === null || problem || busy) return
    const currentProblem = pickProblem(at, clock.now())
    if (currentProblem) {
      setRefused(currentProblem)
      return
    }
    setBusy(true)
    try {
      setRefused(await onPick(at))
    } catch {
      setRefused(BLOCKED.failed)
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog title={title} onClose={onClose} layer="confirm">
      <Stack
        as="form"
        gap="md"
        onSubmit={(e: React.FormEvent) => {
          e.preventDefault()
          void submit()
        }}
      >
        <Stack as="label" gap="xs" text="sm">
          Date and time
          <input
            type="datetime-local"
            aria-label="Date and time"
            value={value}
            min={repeated ? undefined : localInput(now + PICK_MIN_MS)}
            max={repeated ? undefined : localInput(now + SCHEDULE_MAX_MS)}
            onChange={e => {
              select({ value: e.target.value, choice: null })
              setRefused(null)
            }}
            disabled={busy}
            data-send-later-time
            className={`${fieldCls} w-full text-base`}
          />
        </Stack>
        {repeated && (
          <Stack gap="xs">
            <p className="text-sm">The clock reaches this time twice. Choose which one.</p>
            <Chips
              label="Which time"
              value={at ?? undefined}
              disabled={busy}
              options={times.map((time, i) => ({
                value: time,
                label: `${i ? 'Second' : 'First'} · ${new Intl.DateTimeFormat(undefined, {
                  hour: 'numeric',
                  minute: '2-digit',
                  timeZoneName: 'shortOffset',
                }).format(time)}`,
              }))}
              onChange={time => {
                select({ value, choice: time })
                setRefused(null)
              }}
            />
          </Stack>
        )}
        <p className="text-sm text-on-surface-variant">
          {at !== null && !problem ? `${verb} ${whenText(at, now)}` : 'Pick a date and time'}
          {` · ${zone}`}
        </p>
        <p className="text-xs text-on-surface-variant">{note}</p>
        <FieldError message={refused ?? (value ? problem : null)} />
        <DialogActions onCancel={onClose} size="md">
          <Button type="submit" variant="filled" size="md" disabled={!!problem} busy={busy}>
            {confirm}
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}

// The account's scheduled messages: the ones this site sends, and the ones this device sends.
export function ScheduledDialog() {
  const dialog = useStore(s => (s.activeDialog?.kind === 'scheduled' ? s.activeDialog : null))
  const closeDialog = useStore(s => s.closeDialog)
  const hostedOn = useStore(s => s.settings.scheduled_messages)
  const loadScheduled = useStore(s => s.loadScheduled)
  const loadScheduledCounts = useStore(s => s.loadScheduledCounts)
  const more = useStore(s => s.scheduled.pages[''] ?? null)
  const hosted = useHostedItems()
  const hostedOps = useHostedOps()
  const device = useDeviceItems()
  const deviceOps = useDeviceOps()
  const p2pHere = useP2p(s => s.enabled && !s.elsewhere)
  useEffect(() => {
    if (dialog) void loadScheduled('')
  }, [dialog, loadScheduled])
  if (!dialog) return null
  const showHosted = hostedOn || hosted.length > 0
  return (
    <Dialog title="Scheduled messages" onClose={closeDialog} full actor={<ViewActorTag header />}>
      <Stack gap="lg">
        {showHosted && (
          <Stack as="section" gap="2xs" data-scheduled-hosted>
            <SectionHeading>Sent by this site</SectionHeading>
            <OwnLoadNotice
              what="scheduled:"
              lead="Could not load the scheduled messages."
              retry={() => void loadScheduled('', more !== null)}
            />
            <OwnLoadNotice
              what="scheduled_counts"
              lead="Could not count the scheduled messages."
              retry={() => void loadScheduledCounts()}
            />
            <ScheduledList items={hosted} ops={hostedOps} showPlace focus={dialog.focus} />
            {more && (
              <Button place="self-center" onClick={() => void loadScheduled('', true)}>
                Load more
              </Button>
            )}
          </Stack>
        )}
        {deviceOps && p2pHere && (
          <Stack as="section" gap="2xs" data-scheduled-device>
            <SectionHeading>Sent from this device</SectionHeading>
            <ScheduledList items={device} ops={deviceOps} showPlace focus={dialog.focus} />
          </Stack>
        )}
      </Stack>
    </Dialog>
  )
}

// The inbox header's way to the scheduled messages, with the count of unsent ones.
export function ScheduledButton() {
  const openDialog = useStore(s => s.openDialog)
  const failed = useStore(s => s.scheduled.counts?.failed ?? 0)
  const missed = useP2p(s => s.scheduledMissed.length)
  const unsent = failed + missed
  const label = unsent ? labelWith`Scheduled messages, ${unsent} not sent` : 'Scheduled messages'
  return (
    <IconButton
      icon={CalendarClock}
      label={label}
      data-scheduled-open
      onClick={() => openDialog({ kind: 'scheduled' })}
    >
      {unsent > 0 && (
        <Badge aria-hidden place="absolute -top-1 -right-1">
          {unsent}
        </Badge>
      )}
    </IconButton>
  )
}

// P2P messages that were due while the app was closed: never sent without asking.
export function MissedDialog() {
  const identity = useP2pApp()
  const missed = useP2p(s => s.scheduledMissed)
  const items = useDeviceItems()
  const ops = useDeviceOps()
  const openDialog = useStore(s => s.openDialog)
  const [closed, setClosed] = useState<string[]>([])
  const [error, setError] = useState<string | null>(null)
  const clock = useClock()
  const [now] = useState(() => clock.now())
  const shown = items.filter(i => missed.includes(i.key) && !closed.includes(i.key))
  if (!identity || !ops || !shown.length) return null
  const close = () => setClosed(c => [...c, ...shown.map(i => i.key)])
  if (shown.length > 1)
    return (
      <Dialog title="Scheduled messages not sent" onClose={close}>
        <Stack gap="md">
          <p className="text-sm text-on-surface-variant">
            These were due while the app was closed.
          </p>
          <ScheduledList items={shown} ops={ops} showPlace />
          <Row gap="sm" justify="end">
            <Button onClick={close}>Close</Button>
          </Row>
        </Stack>
      </Dialog>
    )
  const [one] = shown
  return (
    <Dialog title="Scheduled message not sent" onClose={close}>
      <Stack gap="md">
        <p className="text-sm">Send the message you scheduled for {whenText(one.at, now)} now?</p>
        <Surface pad="sm" gap="3xs" tone="base">
          <p className="truncate text-sm">
            <Masked text={previewText(summaryOf(one))} />
          </p>
          <p className="truncate text-xs text-on-surface-variant">
            <PlaceLine label={one.label} />
          </p>
        </Surface>
        <FieldError message={error} />
        <Row gap="sm" justify="end" wrap>
          <Button
            size="md"
            variant="danger"
            onClick={() => void ops.remove(one.key).then(setError)}
          >
            Delete
          </Button>
          <Button
            size="md"
            onClick={() => {
              close()
              openDialog({ kind: 'scheduled', focus: one.key })
            }}
          >
            Edit
          </Button>
          <Button
            variant="filled"
            size="md"
            onClick={() => void ops.sendNow(one.key).then(setError)}
          >
            Send
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}
