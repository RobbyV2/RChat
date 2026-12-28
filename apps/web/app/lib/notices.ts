import { previewText } from './invite'
import { plainStamps } from './timestamps'
import type { UserRef } from './types'
import type { NotifyScope, PushKind } from './notify'
import { pauseTimer, resumeTimer, timeLeft, toastTimer, type NoticeTimer } from './toast_timer'

export { pauseTimer, resumeTimer, timeLeft, type NoticeTimer } from './toast_timer'

// In-app toasts. Alerts from one conversation (`key`) stack into one toast that counts them and
// shows the newest. Each toast lives NOTICE_MS from its latest alert; the timer pauses while the
// user hovers or focuses the toasts.

export const NOTICE_MS = 5000
export const NOTICES_MAX = 3

// OS alerts outlive toasts. Keep their read markers local to the receiving account.
export interface AlertReceipt {
  scope: NotifyScope | null
  kind: PushKind | null
  read: { key: string; message: number } | { key: string; ping: number }
}

export interface AlertInput {
  key: string
  receipt?: AlertReceipt
  actor: UserRef | null
  // What the actor did, after their name ("mentioned you"); empty for a plain message.
  action: string
  // Raw message text; spoilers and markdown are masked when shown.
  body: string
  // The body is the name of the file the message holds.
  file?: boolean
  // Display names; `channel` without the #. Both null for a DM.
  server: string | null
  channel: string | null
  dm: boolean
  // Reactions are counted as notifications, everything else as messages.
  message: boolean
  // System notices ("You were removed from") put `lead` before `name` and never stack.
  lead?: string
  name: string
  // Desktop title in streamer mode.
  generic: string
  recipient?: string
  // Routed clicks resolve after navigation. Panel clicks complete in place.
  go: ((switching?: boolean) => void) | ((switching?: boolean) => Promise<void> | false)
}

export interface Notice extends AlertInput {
  id: number
  count: number
  authors: string[]
  messages: boolean
  // Bumped when a new alert restarts the toast, so its progress bar starts over.
  gen: number
  timer: NoticeTimer
}

// Adds an alert: it joins the toast for its conversation (moved to the newest place, timer
// restarted) or becomes a new toast; only the newest NOTICES_MAX stay.
export const addNotice = (
  list: Notice[],
  alert: AlertInput,
  id: number,
  now: number,
  paused: boolean
): Notice[] => {
  const author = alert.actor?.username
  const prev = alert.lead === undefined ? list.find(n => n.key === alert.key) : undefined
  const next: Notice = prev
    ? {
        ...alert,
        id: prev.id,
        count: prev.count + 1,
        authors:
          author && !prev.authors.includes(author)
            ? [...prev.authors, author].slice(-5)
            : prev.authors,
        messages: prev.messages && alert.message,
        gen: prev.gen + 1,
        timer: toastTimer(NOTICE_MS, now, paused),
      }
    : {
        ...alert,
        id,
        count: 1,
        authors: author ? [author] : [],
        messages: alert.message,
        gen: 0,
        timer: toastTimer(NOTICE_MS, now, paused),
      }
  return [...list.filter(n => n !== prev), next].slice(-NOTICES_MAX)
}

export const pauseNotices = (list: Notice[], paused: boolean, now: number) =>
  list.map(n => ({ ...n, timer: paused ? pauseTimer(n.timer, now) : resumeTimer(n.timer, now) }))

export const liveNotices = (list: Notice[], now: number) => {
  const kept = list.filter(n => timeLeft(n.timer, now) > 0)
  return kept.length === list.length ? list : kept
}

// Milliseconds until the next running toast ends; null when none is running.
export const nextNoticeEnd = (list: Notice[], now: number) =>
  list.reduce<number | null>((min, n) => {
    if (n.timer.since === null) return min
    const left = timeLeft(n.timer, now)
    return min === null || left < min ? left : min
  }, null)

// Text pieces. `is` says what a piece names: someone, a server, one of the viewer's accounts, or
// a channel. A piece without it is the app's own words.
export interface Piece {
  text: string
  is?: 'person' | 'server' | 'account' | 'channel'
}

export const headline = (n: Notice): Piece[] => {
  if (n.lead !== undefined) return [{ text: `${n.lead} ` }, { text: n.name, is: 'server' }]
  if (n.count === 1)
    return [{ text: n.name, is: 'person' }, ...(n.action ? [{ text: ` ${n.action}` }] : [])]
  const what = `${n.count} new ${n.messages ? 'messages' : 'notifications'}`
  if (n.authors.length <= 1) return [{ text: `${what} from ` }, { text: n.name, is: 'person' }]
  if (n.channel !== null) return [{ text: `${what} in ` }, { text: `#${n.channel}`, is: 'channel' }]
  return [{ text: what }]
}

const conversationContext = (n: Notice): Piece[] => {
  if (n.lead !== undefined) return []
  if (n.dm) return [{ text: 'Direct message' }]
  const out: Piece[] = []
  if (n.server !== null) out.push({ text: n.server, is: 'server' })
  if (n.channel !== null) {
    if (out.length) out.push({ text: ' · ' })
    out.push({ text: `#${n.channel}`, is: 'channel' })
  }
  return out
}

export const context = (n: Notice): Piece[] => {
  const pieces = conversationContext(n)
  if (n.recipient) {
    if (pieces.length) pieces.push({ text: ' · ' })
    pieces.push({ text: n.recipient, is: 'account' })
  }
  return pieces
}

// Message text for a toast or system notification: markdown and spoilers masked, including a
// spoiler cut open by a short excerpt. Streamer mode shows no text at all.
export const alertBody = (body: string, streamer: boolean) => {
  if (streamer) return ''
  return previewText(plainStamps(body), true)
}

const plain = (pieces: Piece[]) => pieces.map(p => p.text).join('')

// The system notification for a toast, from the same pieces the toast shows.
export const desktopText = (n: Notice, streamer: boolean) => {
  if (streamer) return { title: n.generic, body: '' }
  const named = n.count > 1 && n.authors.length > 1
  const where = n.channel !== null && n.lead === undefined && !named ? ` in #${n.channel}` : ''
  return {
    title: `${plain(headline(n))}${where}${n.recipient ? ' · ' + n.recipient : ''}`,
    body: alertBody(n.body, false),
  }
}
