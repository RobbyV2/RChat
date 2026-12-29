'use client'

import { Name } from './name'
import { accountLabel, personCalled, serverCalled } from '../lib/names'
import { Covered } from './covered'
import { asAccount } from '../lib/people'
import { IconButton, CardButton } from './controls'
import { useEffect, useState } from 'react'
import { User, X } from 'lucide-react'
import { openAccountNotice } from '../lib/client/notice_owner'
import { client } from '../lib/client/client'
import { AccountProvider, useAccount, useClock } from '../lib/client/react'
import type { AccountSession } from '../lib/client/session'
import { useStore as useBoundStore } from 'zustand'
import { resolveNoticeActor } from '../lib/client/view_actor'
import { ActorLabel } from './view_actor'
import { useStore } from '../lib/store'
import {
  alertBody,
  context,
  headline,
  NOTICE_MS,
  timeLeft,
  type Notice,
  type Piece,
} from '../lib/notices'
import { UserAvatar } from './user_avatar'
import { Masked } from './ui'
import { Inset } from './layout'
import { FUNCTIONAL } from '../lib/motion/functional'
import { ToastRegion, useToastCard, useToastReader } from './toast_region'

function Pieces({ pieces }: { pieces: Piece[] }) {
  return pieces.map((p, i) => {
    switch (p.is) {
      case 'person':
        return <Name key={i} of={personCalled(p.text)} />
      case 'server':
        return <Name key={i} of={serverCalled(p.text)} />
      case 'account':
        return <Name key={i} of={accountLabel(p.text)} />
      case 'channel':
        return (
          <Covered key={i} what="channel">
            <Masked text={p.text} />
          </Covered>
        )
      case undefined:
        return <span key={i}>{p.text}</span>
    }
  })
}

// Time left, from where the timer stood when this run of the toast began; pausing freezes it.
function TimeBar({ notice, paused }: { notice: Notice; paused: boolean }) {
  const clock = useClock()
  const [start] = useState(() => timeLeft(notice.timer, clock.now()))
  return (
    <div
      aria-hidden
      className="pointer-events-none absolute inset-x-2 bottom-0 h-0.5 overflow-hidden rounded-full bg-on-surface/10"
    >
      <div
        style={{
          animationDuration: `${start}ms`,
          animationPlayState: paused ? 'paused' : 'running',
          ['--notice-from' as string]: start / NOTICE_MS,
        }}
        className={`h-full origin-left bg-primary ${FUNCTIONAL.countdown}`}
      />
    </div>
  )
}

function NoticeCard({ notice, paused }: { notice: Notice; paused: boolean }) {
  const owner = useAccount()
  const streamer = useStore(s => s.streamer)
  const dismiss = useStore(s => s.dismissNotice)
  const book = useBoundStore(client.book, b => b)
  const recipient = resolveNoticeActor(book, owner, notice.key)
  const conversation = { ...notice, recipient: undefined }
  const where = context(recipient ? conversation : notice)
  const body = alertBody(notice.body, streamer)
  const { actor } = notice
  const { close, frame } = useToastCard(() => dismiss(notice.id))
  return (
    <div
      {...frame}
      className="notification-card relative flex min-w-0 shrink-0 items-center rounded-xl bg-surface-container-high shadow-elevation-2"
    >
      <CardButton
        onClick={event => {
          event.currentTarget.blur()
          dismiss(notice.id)
          openAccountNotice(owner, notice.go)
        }}
        pad="md"
        place="flex-1"
      >
        {actor && !streamer ? (
          <UserAvatar person={asAccount(actor, 'notice')} size={36} />
        ) : (
          <span className="notification-avatar flex shrink-0 items-center justify-center rounded-full bg-surface-container-highest text-on-surface-variant">
            <User size={20} aria-hidden />
          </span>
        )}
        <span className="min-w-0 flex-1">
          <ActorLabel actor={recipient} />
          <span className="block truncate text-sm font-medium">
            <Pieces pieces={headline(notice)} />
          </span>
          {where.length > 0 && (
            <span className="block truncate text-xs text-on-surface-variant">
              <Pieces pieces={where} />
            </span>
          )}
          {body && (
            <span className="block truncate text-sm text-on-surface">
              <Masked text={body} code file={notice.file} />
            </span>
          )}
        </span>
      </CardButton>
      <Inset pad="xs" place="shrink-0">
        <IconButton icon={X} label="Dismiss" size="sm" onClick={close} />
      </Inset>
      <TimeBar key={notice.gen} notice={notice} paused={paused} />
    </div>
  )
}

function AccountNotices() {
  const owner = useAccount()
  const notices = useStore(s => s.notices)
  const { paused, reconcile } = useToastReader()
  useEffect(reconcile, [notices, reconcile])
  useEffect(() => {
    owner.store.getState().pauseNotices(paused)
  }, [owner, paused])
  useEffect(
    () => () => {
      if (client.live().includes(owner)) owner.store.getState().pauseNotices(false)
    },
    [owner]
  )
  return notices.map(n => <NoticeCard key={n.id} notice={n} paused={paused} />)
}

export function NoticeStack({ sessions }: { sessions: readonly AccountSession[] }) {
  return (
    <ToastRegion kind="notifications">
      {sessions.map(session => (
        <AccountProvider key={session.renderKey} session={session}>
          <AccountNotices />
        </AccountProvider>
      ))}
    </ToastRegion>
  )
}
