import {
  Archive,
  CheckCheck,
  FolderInput,
  Inbox,
  MailOpen,
  MinusSquare,
  Pin,
  PinOff,
  ShieldAlert,
  SquareCheck,
  Star,
  StarOff,
  Trash2,
  Volume2,
  VolumeX,
} from 'lucide-react'
import { unnamed } from '../names'
import type { Action } from './types'

// The registry only receives the commands. Keep the selected messages,
// recipients and folder names inside their own mailbox.
export const mailCommands = {
  open: ['Open letter', MailOpen],
  select: ['Select letter', SquareCheck],
  unselect: ['Deselect letter', MinusSquare],
  read: ['Mark as read', CheckCheck],
  pin: ['Pin', Pin],
  unpin: ['Unpin', PinOff],
  mute: ['Mute', VolumeX],
  unmute: ['Unmute', Volume2],
  star: ['Star', Star],
  unstar: ['Unstar', StarOff],
  archive: ['Archive', Archive],
  restore: ['Move to inbox', Inbox],
  move: ['Move to folder', FolderInput],
  spam: ['Move to spam', ShieldAlert],
  trash: ['Move to trash', Trash2],
} as const
export type MailCommand = keyof typeof mailCommands
export type MailCommands = Partial<Record<MailCommand, () => void>>

export const mailRowActions: Action[] = (Object.keys(mailCommands) as MailCommand[]).map(
  (op, i) => ({
    id: 'mail_rows_' + op,
    title: mailCommands[op][0],
    icon: mailCommands[op][1],
    order: 100 + i,
    label: ({ target }) =>
      unnamed(
        target.kind === 'mail_rows' && target.noun === 'notification' && op === 'unselect'
          ? 'Deselect notification'
          : mailCommands[op][0]
      ),
    scope: 'message',
    targets: ['mail_rows'],
    secret: true,
    available: ({ target, via }) =>
      via === 'menu' &&
      target.kind === 'mail_rows' &&
      !target.lifetime.aborted &&
      !!target.commands[op],
    run: ({ target }) => {
      if (target.kind === 'mail_rows' && !target.lifetime.aborted) target.commands[op]?.()
    },
  })
)
