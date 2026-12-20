import { AlarmClock } from 'lucide-react'
import { ops, type Reminder } from '../api/gen'
import { operation, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { notifications } from '../platform'
import { notAName } from '../names'
import {
  aheadText,
  dueOf,
  heldReminders,
  NOTE_MAX,
  parseRemind,
  REMIND_TIMES,
  type HeldReminder,
  type RemindTime,
} from '../reminders'
import type { Action, ActionCtx, ArgStep, Feedback } from './types'

// "Remind me" on a message and `remind me in 2h stretch` in the palette. A hosted message that
// isn't encrypted, and a note alone, are held by the instance; a P2P message or an encrypted one
// by this device.

export const heldOf = (acct: AccountSession) => {
  const alarm = notifications().reminder
  const mark = acct.lifetime.sessionMark()
  return heldReminders(
    acct.keys,
    undefined,
    alarm &&
      (async (scope, id, at) => {
        if (mark.aborted) return
        const enabled = acct.store.getState().notifyPrefs.desktop
        try {
          await alarm(scope, id, enabled ? at : null)
        } catch {
          if (!mark.aborted) toastOn(acct)('Could not update the phone notification')
        }
      })
  )
}

const idOf = (acct: AccountSession) =>
  `${acct.time.now().toString(36)}${Math.floor(Math.random() * 1e9).toString(36)}`

const whenStep: ArgStep = {
  kind: 'choice',
  name: 'when',
  prompt: 'Remind me',
  choices: () => REMIND_TIMES.map(t => ({ value: t.value, label: notAName(t.label) })),
}

// Where a message action's reminder goes: the instance's message, or one this device holds.
type About =
  | { kind: 'hosted'; message: number }
  | { kind: 'held'; room: string | null; channel: string | null; message: string }

const aboutOf = ({ target }: ActionCtx): About | null => {
  if (target.kind === 'message' && target.message.kind !== 'user' && target.message.kind !== 'poll')
    return null
  if (target.kind === 'p2p_message' && target.p.system) return null
  if (target.kind === 'message')
    return target.message.e2ee
      ? {
          kind: 'held',
          room: null,
          channel: target.message.channel_id === null ? null : String(target.message.channel_id),
          message: String(target.message.id),
        }
      : { kind: 'hosted', message: target.message.id }
  if (target.kind === 'p2p_message')
    return {
      kind: 'held',
      room: target.chat.place?.room ?? null,
      channel: target.chat.place?.ch ?? null,
      message: target.p.id,
    }
  return null
}

// Shows `text` as a toast on the view on screen: the P2P identity's, else the account's.
export const toastOn = (acct: AccountSession) => (text: string) => {
  const peer = acct.identities.viewed()
  if (peer) peer.p2pHost.toast(text)
  else acct.store.getState().showToast(text)
}

const told = (ms: number, undo: () => Promise<unknown>): Feedback => ({
  kind: 'ok',
  text: `I'll remind you ${aheadText(ms)}`,
  undo: async () => {
    await undo()
  },
})

// Sets a reminder `inMs` from now about `about` (a note alone without one), on the instance or
// this device.
export async function remind(
  acct: AccountSession,
  about: About | null,
  dueAt: number,
  note: string,
  signal?: AbortSignal
) {
  const now = acct.time.now()
  const clean = note.trim().slice(0, NOTE_MAX)
  if (about?.kind === 'held') {
    const held = heldOf(acct)
    const id = idOf(acct)
    await held.add({
      id,
      dueAt,
      note: clean,
      room: about.room,
      channel: about.channel,
      message: about.message,
    })
    return told(dueAt - now, async () => held.remove(id))
  }
  const reminder = await sendTo(
    acct,
    operation(ops.create_reminder, {
      signal,
      body: {
        due_at: Math.floor(dueAt / 1000),
        note: clean,
        ...(about ? { message_id: about.message } : {}),
      },
    })
  )
  return told(dueAt - now, () => hostedLine(acct, reminder).done())
}

export const reminderActions: Action[] = [
  {
    id: 'remind_message',
    title: 'Remind me',
    icon: AlarmClock,
    scope: 'message',
    targets: ['message', 'p2p_message'],
    order: 295,
    keywords: ['reminder', 'later'],
    available: ctx => aboutOf(ctx) !== null && !ctx.s.guest,
    args: [
      whenStep,
      {
        kind: 'text',
        log: 'hide',
        name: 'note',
        prompt: 'Note (optional)',
        check: text => (text.length > NOTE_MAX ? 'That note is too long' : null),
      },
    ],
    run: (ctx, { when, note }) =>
      remind(
        ctx.acct,
        aboutOf(ctx),
        dueOf(when as RemindTime, ctx.acct.time.now()),
        note ?? '',
        ctx.signal
      ),
  },
  {
    id: 'remind',
    title: 'Remind me in',
    icon: AlarmClock,
    scope: 'global',
    keywords: ['reminder', 'remind me'],
    available: ctx => !ctx.s.guest && !!ctx.s.me,
    args: [
      {
        kind: 'text',
        log: 'hide',
        name: 'what',
        prompt: '2h stretch',
        check: t => (parseRemind(`remind me in ${t}`) ? null : 'Try 20m, 2h or 3d and a note'),
      },
    ],
    parse: text => (parseRemind(text) ? text.replace(/^\s*remind me in\s+/i, '') : null),
    run: (ctx, { what }) => {
      const got = parseRemind(`remind me in ${what}`)
      if (got) return remind(ctx.acct, null, ctx.acct.time.now() + got.inMs, got.note, ctx.signal)
    },
  },
]

// One reminder as the list shows it, of the instance or of this device.
export interface ReminderLine {
  key: string
  note: string
  // Milliseconds.
  dueAt: number
  delivered: boolean
  snooze: () => Promise<unknown>
  done: () => Promise<unknown>
}

// How long Snooze puts a reminder off.
export const SNOOZE_MS = 3_600_000

const hostedLine = (acct: AccountSession, r: Reminder): ReminderLine => ({
  key: `h${r.id}`,
  note: r.note,
  dueAt: r.due_at * 1000,
  delivered: r.delivered_at !== null,
  snooze: () =>
    sendTo(
      acct,
      operation(ops.snooze_reminder, {
        path: { id: r.id },
        body: { due_at: Math.floor((acct.time.now() + SNOOZE_MS) / 1000) },
      })
    ),
  done: () => sendTo(acct, operation(ops.delete_reminder, { path: { id: r.id } })),
})

const heldLine = (acct: AccountSession, r: HeldReminder): ReminderLine => ({
  key: `d${r.id}`,
  note: r.note,
  dueAt: r.dueAt,
  delivered: r.delivered,
  snooze: async () => heldOf(acct).snooze(r.id, acct.time.now() + SNOOZE_MS),
  done: async () => heldOf(acct).remove(r.id),
})

// A page of the instance's reminders of the account, soonest first.
export const hostedReminderPage = (acct: AccountSession, cursor: string | null) =>
  sendTo(
    acct,
    operation(ops.list_reminders, { query: cursor === null ? {} : { after: cursor } })
  ).then(p => ({ items: p.reminders.map(r => hostedLine(acct, r)), next: p.next }))

// The reminders this device holds for the account, the ones not yet delivered first, soonest
// first.
export const heldReminderLines = async (acct: AccountSession) =>
  (await heldOf(acct).list())
    .sort((a, b) => Number(a.delivered) - Number(b.delivered) || a.dueAt - b.dueAt)
    .map(r => heldLine(acct, r))
