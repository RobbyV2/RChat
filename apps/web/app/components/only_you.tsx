'use client'

import { useLayoutEffect, useMemo, useRef, type KeyboardEvent, type ReactNode } from 'react'
import { AlarmClock, Bot, Clock, EyeOff, ShieldCheck, TriangleAlert } from 'lucide-react'
import { actionPress, openActionMenu } from '../lib/actions/menu'
import type { Target } from '../lib/actions/types'
import type { NoticeKind } from '../lib/api/gen'
import { useAccount } from '../lib/client/react'
import { useMessageLook } from '../lib/display_store'
import { focusComposerOf, holdTabStop, moveRowFocus, releaseRowFocus } from '../lib/row_focus'
import { rowKeyAct } from '../lib/row_keys'
import { roomName, serverName } from '../lib/names'
import { useP2p, useP2pApp } from '../lib/client/p2p_react'
import { ownsP2pServer } from '../lib/p2p/server/types'
import type { LocalNotice } from '../lib/p2p/server/notices'
import { unseenNotices } from '../lib/only_you'
import { useStore } from '../lib/store'
import { longPress } from './context_menu'
import { Pressable } from './controls'
import { groupPadCls, rowAccentCls, rowFocusCls } from './grouped_row'
import { AuthorLayout, CompactLayout } from './message_layout'
import { MessageTime } from './timestamp'
import { Row, Stack, Surface } from './layout'
import { Name } from './name'

export const ONLY_YOU = 'Only you can see this'
export const DISMISS = 'Dismiss'
export const OPEN = 'Open'
export const NOTICES = 'Notices'

// Hosted notices identify their source by kind. A local room can also name the
// automation or moderator. Neither is a public account that can be messaged.
const sources = {
  automation: { title: 'Automation', Icon: Bot },
  reminder: { title: 'Reminder', Icon: AlarmClock },
  scheduled: { title: 'Scheduled message', Icon: Clock },
  security: { title: 'Account security', Icon: ShieldCheck },
  warning: { title: 'Warning', Icon: TriangleAlert },
} satisfies Record<NoticeKind, { title: string; Icon: typeof Bot }>

function NoticeAction({ label, run }: { label: string; run: () => void }) {
  return (
    <Pressable inline label={label} onClick={run}>
      <Row
        as="span"
        gap="none"
        look="min-h-6 font-medium text-code-blue underline-offset-2 hover:underline"
      >
        {label}
      </Row>
    </Pressable>
  )
}

export function OnlyYouRow({
  text,
  from,
  kind = 'automation',
  ts,
  channel = false,
  onDismiss,
  onOpen,
}: {
  text: string
  from?: ReactNode
  kind?: NoticeKind
  ts?: number
  channel?: boolean
  onDismiss: () => void
  onOpen?: () => void
}) {
  const acct = useAccount()
  const look = useMessageLook()
  const { title, Icon } = sources[kind]
  // A sync can dismiss the row while its menu is open. An automation button
  // can also replace its answer in place, without unmounting the row.
  const live = useRef<Extract<Target, { kind: 'private_reply' }> | null>(null)
  useLayoutEffect(() => {
    const row = new AbortController()
    live.current = { kind: 'private_reply', text, dismiss: onDismiss, lifetime: row.signal }
    return () => {
      live.current = null
      row.abort()
    }
  }, [acct, kind, text, ts, onDismiss])
  const show = (x: number, y: number) => {
    const target = live.current
    if (target && target.text === text) openActionMenu(x, y, target, {}, acct)
  }
  const onKey = (e: KeyboardEvent<HTMLElement>) => {
    const row = e.currentTarget
    if (row !== e.target) return
    const act = rowKeyAct(e)
    if (act?.kind === 'move') moveRowFocus(row, act.to)
    else if (act?.kind === 'leave') focusComposerOf(row)
    else if (act?.kind === 'delete') onDismiss()
    else if (act?.kind === 'menu') {
      const { left, top } = row.getBoundingClientRect()
      show(left + 24, top + 24)
    } else if (act?.kind === 'copy' && !window.getSelection()?.toString() && live.current) {
      actionPress('private_reply_copy_text', live.current, acct)?.(0, 0)
    } else return
    e.preventDefault()
    e.stopPropagation()
  }
  const body = text && (
    <p
      data-private-text
      className="md-p text-message wrap-anywhere whitespace-pre-wrap text-on-surface"
    >
      {text}
    </p>
  )
  const footer = (
    <Row data-private-footer gap="sm" wrap lineGap="none" text="xs" ink="muted">
      <Row as="span" gap="2xs" place="min-w-0">
        <EyeOff size={13} aria-hidden className="shrink-0" />
        <span className="min-w-0 wrap-anywhere">{ONLY_YOU}</span>
      </Row>
      {onOpen && <NoticeAction label={OPEN} run={onOpen} />}
      <NoticeAction label={DISMISS} run={onDismiss} />
    </Row>
  )
  const highlight =
    `relative ${rowAccentCls} bg-code-blue/10 before:bg-code-blue hover:bg-code-blue/15` as const
  const time = ts !== undefined && (
    <MessageTime ts={ts} className="max-w-full text-xs text-on-surface-variant" />
  )
  const source = (
    <span data-private-source className="min-w-0 truncate text-sm font-medium text-on-surface">
      {from ?? title}
    </span>
  )
  // The Inbox and a button's immediate answer already have their own containers.
  if (!channel) {
    return (
      <Surface
        role="note"
        data-only-you
        {...longPress(show)}
        pad="sm"
        inset="chip"
        tone="plain"
        radius="md"
        look={highlight}
      >
        {(from || time) && (
          <Row gap="sm" wrap lineGap="none">
            {source}
            {time}
          </Row>
        )}
        {body}
        {footer}
      </Surface>
    )
  }
  const picture = look.avatar !== null && (
    <span
      aria-hidden
      className="inline-flex items-center justify-center rounded-full bg-code-blue/15 text-code-blue"
      style={{ width: look.avatar, height: look.avatar }}
    >
      <Icon size={look.compact ? 14 : 20} />
    </span>
  )
  return (
    <div
      role="note"
      data-only-you
      data-row-focus=""
      tabIndex={-1}
      {...longPress(show)}
      onKeyDown={onKey}
      onFocus={e => {
        if (e.target === e.currentTarget) holdTabStop(e.currentTarget)
      }}
      onBlur={e => {
        if (e.target === e.currentTarget && e.relatedTarget) releaseRowFocus(e.currentTarget)
      }}
      className={`${highlight} ${rowFocusCls} ${groupPadCls(true, true)}`}
    >
      {look.compact && ts !== undefined ? (
        <CompactLayout ts={ts} picture={picture} byline={source} footer={footer}>
          {body}
        </CompactLayout>
      ) : (
        <AuthorLayout
          picture={picture}
          byline={
            <>
              {source}
              {time}
            </>
          }
        >
          {body}
          {footer}
        </AuthorLayout>
      )}
    </div>
  )
}

const NO_PEER: Readonly<Record<string, readonly LocalNotice[]>> = {}

// The inbox's notices: every unseen reply only you see, hosted and from the P2P servers of the
// identity shown, with its server, and Open to go to its channel. `onOpen` runs after going there.
export function InboxNotices({ onOpen }: { onOpen?: () => void }) {
  const onlyYou = useStore(s => s.onlyYou)
  const servers = useStore(s => s.me?.servers)
  const dismiss = useStore(s => s.dismissNotices)
  const openChannel = useStore(s => s.openChannel)
  const identity = useP2pApp()
  const peerKept = useP2p(s => s.onlyYou ?? NO_PEER)
  const rooms = useP2p(s => s.servers)
  const rows = useMemo(() => unseenNotices(onlyYou), [onlyYou])
  const peerRows = useMemo(
    () =>
      Object.entries(peerKept)
        .flatMap(([room, kept]) => kept.map(n => ({ room, n })))
        .sort((a, b) => a.n.at - b.n.at)
        .slice(-20),
    [peerKept]
  )
  if (!rows.length && !peerRows.length) return null
  return (
    <Surface tone="plain" radius="none" border="bottom" pad="md" inset="bar" place="shrink-0">
      <Stack gap="sm" data-inbox-notices>
        <Row gap="sm" text="xs" ink="muted">
          <span>{NOTICES}</span>
        </Row>
        {rows.map(n => {
          const server = servers?.find(s => s.name === n.server)
          const go =
            n.server && n.channel_id !== null && n.channel_id !== undefined
              ? () => {
                  void openChannel(n.server as string, n.channel_id as number)
                  onOpen?.()
                }
              : undefined
          return (
            <OnlyYouRow
              key={n.id}
              kind={n.kind}
              ts={n.created_at}
              text={n.text}
              from={server ? <Name of={serverName(server)} look="truncate" /> : undefined}
              onDismiss={() => void dismiss([n.id])}
              onOpen={go}
            />
          )
        })}
        {identity &&
          peerRows.map(({ room, n }) => {
            const v = rooms[room]
            const own = !!v && ownsP2pServer(v, identity.useP2p.getState().me)
            return (
              <OnlyYouRow
                key={`${room}/${n.id}`}
                kind={n.kind}
                ts={n.at / 1000}
                text={n.text}
                from={v ? <Name of={roomName(v.name, own)} look="truncate" /> : undefined}
                onDismiss={() => identity.p2pServer.dismissOnlyYou(room, n.id)}
                onOpen={
                  v
                    ? () => {
                        void identity.p2pServer.open(room, n.channel)
                        onOpen?.()
                      }
                    : undefined
                }
              />
            )
          })}
      </Stack>
    </Surface>
  )
}
