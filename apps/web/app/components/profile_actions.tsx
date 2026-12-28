'use client'

import { useId, useLayoutEffect, useRef, useState } from 'react'
import {
  ArrowRightLeft,
  Ban,
  ChevronDown,
  ChevronUp,
  Eraser,
  Gavel,
  LockOpen,
  MessageCircle,
  Newspaper,
  NotebookPen,
  Pencil,
  Plus,
  Send,
  Shield,
  ShieldMinus,
  ShieldPlus,
  Timer,
  TimerOff,
  TriangleAlert,
  UserRound,
  UserMinus,
  type LucideIcon,
} from 'lucide-react'
import { sendKey } from '../lib/keys'
import type { Label } from '../lib/names'
import type { ProfileAction } from '../lib/profile'
import { Button, IconButton, ListRow, TextField } from './controls'
import { Row, Stack } from './layout'
import type { ProfileSection } from './profile_posts'

export function ProfileShortcuts({
  posts,
  compose,
  open,
  edit,
  editServer,
}: {
  posts: boolean
  compose: boolean
  open?: (section: ProfileSection) => void
  edit?: () => void
  editServer?: () => void
}) {
  if (!open && !edit && !editServer) return null
  return (
    <Row role="group" aria-label="Profile actions" gap="xs" wrap>
      {open && (
        <Button
          variant="filled"
          icon={UserRound}
          place="max-w-full"
          onClick={() => open('profile')}
        >
          View full profile
        </Button>
      )}
      {open && posts && (
        <Button variant="tonal" icon={Newspaper} place="max-w-full" onClick={() => open('posts')}>
          Posts
        </Button>
      )}
      {open && posts && compose && (
        <Button variant="tonal" icon={Plus} place="max-w-full" onClick={() => open('new')}>
          New post
        </Button>
      )}
      {edit && (
        <Button variant="tonal" icon={Pencil} place="max-w-full" onClick={edit}>
          Edit profile
        </Button>
      )}
      {editServer && (
        <Button variant="tonal" place="max-w-full" onClick={editServer}>
          Edit server profile
        </Button>
      )}
    </Row>
  )
}

export function ProfileMessage({
  placeholder,
  blocked,
  limit,
  text,
  setText,
  send,
}: {
  placeholder: Label
  blocked: string | null
  limit: number
  text: string
  setText: (value: string) => void
  send: () => void
}) {
  const reason = useId()
  const input = useRef<HTMLInputElement>(null)
  useLayoutEffect(() => input.current?.focus(), [])
  const draft = !!text.trim()
  return (
    <Stack gap="xs">
      <Row gap="xs">
        <TextField
          ref={input}
          disabled={!!blocked}
          aria-describedby={blocked ? reason : undefined}
          surface="low"
          value={text}
          maxLength={limit}
          onChange={e => setText(e.target.value)}
          onKeyDown={e => {
            if (sendKey(e)) {
              e.preventDefault()
              send()
            }
          }}
          label="Send a direct message"
          labelShown={false}
          placeholder={placeholder}
        />
        <IconButton
          icon={draft ? Send : MessageCircle}
          size="lg"
          tone={draft ? 'filled' : 'primary'}
          label={draft ? 'Send message' : 'Open direct message'}
          onClick={send}
          disabled={!!blocked}
        />
      </Row>
      {blocked && (
        <p id={reason} role="status" className="text-sm text-on-surface-variant">
          {blocked}
        </p>
      )}
    </Stack>
  )
}

const ACTIONS: Record<ProfileAction, { label: string; icon: LucideIcon; danger?: boolean }> = {
  kick: { label: 'Kick', icon: UserMinus, danger: true },
  server_ban: { label: 'Ban from server', icon: Ban, danger: true },
  timeout: { label: 'Time out', icon: Timer, danger: true },
  untimeout: { label: 'Remove timeout', icon: TimerOff },
  profile_reset: { label: 'Reset server profile', icon: Eraser, danger: true },
  profile_unlock: { label: 'Unlock server profile', icon: LockOpen },
  promote: { label: 'Promote to Admin', icon: ShieldPlus },
  revoke: { label: 'Revoke Admin', icon: ShieldMinus, danger: true },
  transfer: { label: 'Transfer Admin', icon: ArrowRightLeft, danger: true },
  site_ban: { label: 'Ban site-wide', icon: Gavel, danger: true },
}

// Changing an existing timeout uses the same danger state as the member menu.
export const cardDanger = (a: ProfileAction, timedOut: boolean) =>
  !!ACTIONS[a].danger && !(a === 'timeout' && timedOut)

export function ProfileModeration({
  actions,
  timedOut,
  run,
  notes,
  warn,
}: {
  actions: ProfileAction[]
  timedOut: boolean
  run: (action: ProfileAction) => void
  notes?: () => void
  warn?: () => void
}) {
  const [open, setOpen] = useState(false)
  const id = useId()
  const Chevron = open ? ChevronUp : ChevronDown
  if (!notes && !warn && !actions.length) return null
  return (
    <>
      <ListRow
        icon={Shield}
        label="Moderation"
        trailing={<Chevron size={18} aria-hidden />}
        aria-expanded={open}
        aria-controls={id}
        onClick={() => setOpen(value => !value)}
        wrap
      />
      <div id={id} hidden={!open}>
        {open && (
          <Stack gap="none" role="group" aria-label="Moderation">
            {notes && <ListRow icon={NotebookPen} label="Staff notes" onClick={notes} wrap />}
            {warn && (
              <ListRow tone="danger" icon={TriangleAlert} label="Warn" onClick={warn} wrap />
            )}
            {actions.map(action => (
              <ListRow
                key={action}
                onClick={() => run(action)}
                tone={cardDanger(action, timedOut) ? 'danger' : 'plain'}
                icon={ACTIONS[action].icon}
                label={action === 'timeout' && timedOut ? 'Change timeout' : ACTIONS[action].label}
                wrap
              />
            ))}
          </Stack>
        )}
      </div>
    </>
  )
}
