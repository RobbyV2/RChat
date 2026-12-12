// Send later on the composer's Send button (right-click, long-press, Mod+Shift+Enter) and the
// palette, the account's scheduled messages, and the rows of their lists. Hosted and P2P drafts
// and rows read the same way.

import {
  CalendarClock,
  CalendarDays,
  Clock,
  Pencil,
  Play,
  RotateCcw,
  SendHorizontal,
  Sunrise,
  Trash2,
} from 'lucide-react'
import type { AccountSession } from '../client/session'
import {
  type ComposerDraft,
  isUnsent,
  type PresetKind,
  presetLabel,
  presetTime,
  PRESET_KINDS,
  type ScheduledRow,
  whenText,
} from '../scheduled'
import { signedIn } from './global'
import type { Action, ActionCtx, ArgChoice } from './types'
import { unnamed, notAName } from '../names'

const PICK = 'pick'

const WHEN = [...PRESET_KINDS, PICK] as const
type When = (typeof WHEN)[number]
const ICONS = { hour: Clock, tomorrow: Sunrise, monday: CalendarDays, pick: CalendarClock }
const TITLES = {
  hour: 'In 1 hour',
  tomorrow: 'Tomorrow morning',
  monday: 'Next Monday',
  pick: 'Pick a date and time',
} as const

// Keep the active thread and underlying conversation in focus order. Closing the
// thread restores the conversation as the palette target without a new click.
type Reader = () => ComposerDraft | null
const open = new WeakMap<AccountSession, Set<Reader>>()

// Focusing the same reader again changes its order without creating a second registration.
export const setOpenComposer = (acct: AccountSession, now: Reader) => {
  const readers = open.get(acct) ?? new Set<Reader>()
  open.set(acct, readers)
  readers.delete(now)
  readers.add(now)
  return () => {
    readers.delete(now)
    if (open.get(acct) === readers && !readers.size) open.delete(acct)
  }
}

const draftOf = ({ target, acct }: ActionCtx): ComposerDraft | null => {
  if (target.kind === 'composer') return target.now()
  if (target.kind === 'none') {
    const selected = Array.from(open.get(acct) ?? []).at(-1)
    return selected?.() ?? null
  }
  return null
}

const rowOf = ({ target }: ActionCtx): ScheduledRow | null =>
  target.kind === 'scheduled' ? target.now() : null

const at = (kind: PresetKind, now: number) => presetTime(kind, new Date(now))

// The button menu, keyboard, palette and Reschedule sheet share one order,
// label and time calculation. Only the destination decides which write to do.
const label = (when: When, now: number) =>
  when === PICK ? unnamed(TITLES.pick) : notAName(presetLabel(when, new Date(now)))

const subtitle = (when: When, blocked: string | null, now: number) =>
  blocked ?? (when === PICK ? undefined : whenText(at(when, now), now))

const choices = (blocked: string | null, now: number): ArgChoice[] =>
  WHEN.map(value => ({
    value,
    icon: ICONS[value],
    label: label(value, now),
    subtitle: subtitle(value, blocked, now),
    disabled: blocked !== null,
  }))

function choose(when: string, now: number, target: ComposerDraft | ScheduledRow | null) {
  if (!target || ('blocked' in target ? target.blocked : target.item.state === 'sending')) return
  if (when === PICK) return target.pick()
  const preset = PRESET_KINDS.find(kind => kind === when)
  if (!preset) return
  const time = at(preset, now)
  if ('reschedule' in target) void target.reschedule(time)
  else void target.schedule(time)
}

const composerChoice = (when: When, index: number): Action => ({
  id: `send_later_${when}`,
  title: TITLES[when],
  icon: ICONS[when],
  scope: 'channel',
  targets: ['composer'],
  order: 100 + index * 10,
  label: ctx => label(when, ctx.acct.time.now()),
  subtitle: ctx => subtitle(when, draftOf(ctx)?.blocked ?? null, ctx.acct.time.now()),
  available: ctx => draftOf(ctx) !== null,
  disabled: ctx => !!draftOf(ctx)?.blocked,
  run: ctx => choose(when, ctx.acct.time.now(), draftOf(ctx)),
})

export const scheduledActions: Action[] = [
  ...WHEN.map(composerChoice),
  {
    id: 'send_later',
    title: 'Send later',
    keywords: ['schedule', 'scheduled'],
    icon: CalendarClock,
    scope: 'channel',
    group: 'commands',
    available: ctx => ctx.via === 'palette' && draftOf(ctx) !== null,
    args: [
      {
        kind: 'choice',
        name: 'when',
        prompt: 'When',
        choices: ctx => choices(draftOf(ctx)?.blocked ?? null, ctx.acct.time.now()),
      },
    ],
    run: (ctx, args) => choose(args.when, ctx.acct.time.now(), draftOf(ctx)),
  },
  {
    id: 'scheduled_open',
    title: 'Scheduled messages',
    keywords: ['send later', 'schedule'],
    icon: CalendarClock,
    scope: 'global',
    group: 'navigation',
    available: ({ s }) => signedIn(s),
    run: ({ acct }) => acct.store.getState().openDialog({ kind: 'scheduled' }),
  },
  {
    id: 'scheduled_edit',
    title: 'Edit',
    icon: Pencil,
    scope: 'message',
    targets: ['scheduled'],
    order: 100,
    available: ctx => {
      const r = rowOf(ctx)
      return r !== null && r.item.state !== 'sending' && r.item.poll === null
    },
    run: ctx => rowOf(ctx)?.edit(),
  },
  {
    id: 'scheduled_send_now',
    title: 'Send now',
    icon: SendHorizontal,
    scope: 'message',
    targets: ['scheduled'],
    order: 110,
    label: ctx => {
      const r = rowOf(ctx)
      return unnamed(r && isUnsent(r.item) ? 'Retry' : 'Send now')
    },
    iconFor: ctx => {
      const r = rowOf(ctx)
      return r && isUnsent(r.item) ? RotateCcw : SendHorizontal
    },
    available: ctx => {
      const r = rowOf(ctx)
      return r !== null && r.item.state !== 'sending' && r.item.state !== 'paused'
    },
    run: ctx => void rowOf(ctx)?.sendNow(),
  },
  {
    id: 'scheduled_resume',
    title: 'Resume',
    icon: Play,
    scope: 'message',
    targets: ['scheduled'],
    order: 110,
    available: ctx => rowOf(ctx)?.item.state === 'paused',
    run: ctx => void rowOf(ctx)?.resume(),
  },
  {
    id: 'scheduled_reschedule',
    title: 'Reschedule',
    icon: CalendarClock,
    scope: 'message',
    targets: ['scheduled'],
    order: 120,
    available: ctx => {
      const r = rowOf(ctx)
      return r !== null && r.item.state !== 'sending'
    },
    args: [
      {
        kind: 'choice',
        name: 'when',
        prompt: 'When',
        choices: ctx => choices(null, ctx.acct.time.now()),
      },
    ],
    run: (ctx, args) => choose(args.when, ctx.acct.time.now(), rowOf(ctx)),
  },
  {
    id: 'scheduled_delete',
    title: 'Delete',
    icon: Trash2,
    danger: true,
    scope: 'message',
    targets: ['scheduled'],
    order: 300,
    available: ctx => {
      const r = rowOf(ctx)
      return r !== null && r.item.state !== 'sending'
    },
    args: [
      {
        kind: 'confirm',
        title: 'Delete Scheduled Message',
        body: () => 'It will not be sent.',
        confirm: 'Delete',
      },
    ],
    run: ctx => void rowOf(ctx)?.remove(),
  },
]
