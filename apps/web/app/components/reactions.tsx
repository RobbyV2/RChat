'use client'

import { Name } from './name'
import { handleName, personCalled, personName, notAName } from '../lib/names'
import { nameWithUsername } from '../lib/display_name'
import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { MessageSquareText, SmilePlus } from 'lucide-react'
import { useMask, useStore } from '../lib/store'
import type { Message, Reaction, UserRef } from '../lib/types'
import {
  fullTitle,
  canAddEmoji,
  reactionsFull,
  emojiCode,
  peopleText,
  reacted,
  reactionLabel,
  reactorNames,
  reactorsParts,
} from '../lib/reactions'
import { EmojiPicker, useEmojiNow, useTopEmojis } from './emoji_picker'
import { COARSE_QUERY, longPress, useMedia } from './context_menu'
import { ShownAvatar, useShown, useViewServer } from './shown_user'
import { CloseButton, Sheet, useOwnCheck } from './ui'
import { centerEmoji } from '../lib/emoji_center'
import { useChat } from '../lib/place/use_chat'
import { Surface, Row, Inset } from './layout'
import { time } from '../lib/platform/time'
import { Chip, IconButton } from './controls'
import { Tooltip } from './tooltip'
import { plays, playsOn } from '../lib/motion/play'
import { sealedViewOf } from '../lib/slices/e2ee'

// The message with the reactions this device shows: an encrypted one's as this device opened
// them.
export function useShownReactions(m: Message): Message {
  const sealed = useStore(s => (m.e2ee ? sealedViewOf(s, m)?.reactions : undefined))
  return useMemo(() => (m.e2ee ? { ...m, reactions: sealed ?? [] } : m), [m, sealed])
}

const EMPTY: Reaction[] = []

const stop = (e: { stopPropagation: () => void }) => e.stopPropagation()

const shield = {
  onClick: stop,
  onMouseDown: stop,
  onPointerDown: stop,
  onTouchStart: stop,
  onTouchMove: stop,
  onTouchEnd: stop,
  onContextMenu: stop,
  onKeyDown: stop,
}
// The glyph moves by the emoji font's own offset (`centerEmoji`) to line up with the count.
const emojiCls = 'relative top-emoji-shift font-emoji text-base leading-none'

function useReactors(m: Message, emoji: string, enabled: boolean) {
  const { loadReactors: load } = useChat()
  const [got, setGot] = useState<{
    m: Message
    emoji: string
    load: typeof load
    list: UserRef[]
  } | null>(null)
  useEffect(() => {
    if (!enabled) return
    let live = true
    const finish = (list: UserRef[]) => {
      if (live) setGot({ m, emoji, load, list })
    }
    load(m, emoji).then(finish, () => finish([]))
    return () => {
      live = false
    }
  }, [enabled, m, emoji, load])
  return enabled && got?.m === m && got.emoji === emoji && got.load === load ? got.list : null
}

const reactionAria = (r: Reaction) =>
  notAName(
    `${r.emoji}, ${r.count} ${r.count === 1 ? 'reaction' : 'reactions'}${r.me ? ', including you' : ''}`
  )

function ReactionTooltip({ m, r }: { m: Message; r: Reaction }) {
  const streamer = useStore(s => s.streamer)
  const data = useEmojiNow()
  const users = useReactors(m, r.emoji, !streamer)
  const own = useOwnCheck()
  const mask = useMask()
  const code = data ? emojiCode(data, r.emoji) : null
  const names = users?.length ? reactorNames(users, own, mask) : null

  return (
    <Row gap="sm" data-reaction-tooltip>
      <span className="sr-only">{reactionLabel(r.emoji, code, names, r.count, streamer)}</span>
      <span aria-hidden className="shrink-0 font-emoji text-3xl leading-none">
        {r.emoji}
      </span>
      <span aria-hidden className="text-sm leading-snug">
        {code && <span className="font-semibold">:{code}: </span>}
        reacted by{' '}
        {streamer || names === null
          ? peopleText(r.count)
          : reactorsParts(users ?? [], r.count).map((p, i) =>
              typeof p === 'string' ? (
                p
              ) : (
                <Name key={i} of={personCalled(nameWithUsername(p.who), p.who.username)} />
              )
            )}
      </span>
    </Row>
  )
}

function ReactionChip({
  m,
  r,
  canReact,
  canRemove,
  onList,
}: {
  m: Message
  r: Reaction
  canReact: boolean
  canRemove: boolean
  onList: (emoji: string) => void
}) {
  const { toggleReaction: toggle } = useChat()
  const active = r.me ? canRemove : canReact && canAddEmoji(m, r.emoji)
  return (
    <Tooltip content={<ReactionTooltip m={m} r={r} />}>
      <Chip
        ref={plays('reaction.add')}
        data-reaction={r.emoji}
        {...longPress(() => onList(r.emoji))}
        onClick={() => {
          if (active) toggle(m, r.emoji)
          else onList(r.emoji)
        }}
        variant="reaction"
        plain
        on={r.me}
        label={reactionAria(r)}
      >
        <span aria-hidden className={emojiCls}>
          {r.emoji}
        </span>
        <span ref={playsOn('reaction.count', r.count)} aria-hidden className="inline-block">
          {r.count}
        </span>
      </Chip>
    </Tooltip>
  )
}

export function AddReactionChip({ m, standalone }: { m: Message; standalone?: boolean }) {
  const { toggleReaction: toggle } = useChat()
  const ref = useRef<HTMLButtonElement>(null)
  const keyboard = useRef(false)
  const [open, setOpen] = useState(false)
  const full = reactionsFull(m)
  return (
    <>
      <Chip
        as="action"
        variant="reaction"
        place={standalone ? 'shrink-0 pointer-coarse:hidden' : undefined}
        icon={SmilePlus}
        label="Add reaction"
        title={full ? fullTitle() : 'Add reaction'}
        ref={ref}
        data-add-reaction=""
        data-standalone={standalone || undefined}
        aria-haspopup="dialog"
        aria-disabled={full || undefined}
        aria-expanded={open}
        onClick={e => {
          if (full) return
          keyboard.current = e.detail === 0
          setOpen(o => !o)
        }}
      />
      {open && (
        <EmojiPicker
          anchor={ref.current}
          side="top"
          align="start"
          label="Add reaction"
          onPick={e => toggle(m, e, false)}
          onClose={() => {
            setOpen(false)
            if (keyboard.current) time().frame(() => ref.current?.focus())
          }}
        />
      )}
    </>
  )
}

export function ReactionBar({
  m: stored,
  canReact,
  canRemove,
  onThread,
}: {
  m: Message
  canReact: boolean
  canRemove: boolean
  onThread?: () => void
}) {
  const m = useShownReactions(stored)
  const list = m.reactions ?? EMPTY
  const [sheet, setSheet] = useState<string | null>(null)
  useEffect(centerEmoji, [])
  const thread = onThread && m.reply_count > 0
  if (!list.length && !thread) return null
  const replyNoun = m.reply_count === 1 ? 'reply' : 'replies'
  return (
    <Row data-reactions gap="3xs" wrap lineGap="none" align="stretch" look="@container/reactions">
      {list.map(r => (
        <ReactionChip
          key={r.emoji}
          m={m}
          r={r}
          canReact={canReact}
          canRemove={canRemove}
          onList={setSheet}
        />
      ))}
      {canReact && <AddReactionChip m={m} />}
      {thread && (
        <Chip
          as="action"
          variant="reaction"
          icon={MessageSquareText}
          title="Open thread"
          label={notAName(`${m.reply_count} ${replyNoun}`)}
          data-thread-chip
          onClick={onThread}
        >
          <span>
            {m.reply_count}
            <span className="@max-[6rem]/reactions:hidden"> {replyNoun}</span>
          </span>
        </Chip>
      )}
      {sheet !== null && <ReactorsSheet m={m} start={sheet} onClose={() => setSheet(null)} />}
    </Row>
  )
}

// A reactor under the name the open server shows.
function ReactorName({ user, server }: { user: UserRef; server: string | null }) {
  const shown = useShown(user, server)
  return <Name of={personName(shown)} look="block truncate text-sm font-medium text-on-surface" />
}

function ReactorsSheet({ m, start, onClose }: { m: Message; start: string; onClose: () => void }) {
  const server = useViewServer()
  const coarse = useMedia(COARSE_QUERY)
  const list = m.reactions ?? EMPTY
  const [picked, setPicked] = useState(start)
  const current = list.find(r => r.emoji === picked) ?? list[0]
  const users = useReactors(m, current?.emoji ?? '', current !== undefined)
  const titleId = useId()
  useEffect(() => {
    if (!current) onClose()
  }, [current, onClose])
  if (!current) return null
  const more = users?.length ? current.count - users.length : 0

  return createPortal(
    <Sheet
      sheet={coarse}
      float={{ place: 'center-wide' }}
      selectable={!coarse}
      overlay={shield}
      onClose={onClose}
      aria-labelledby={titleId}
      data-popover=""
    >
      <Inset row pad="lg" inset="bar" justify="between" place="shrink-0">
        <h2 id={titleId} className="text-base font-medium text-on-surface">
          Reactions
        </h2>
        {!coarse && <CloseButton onClick={onClose} />}
      </Inset>
      <Inset
        role="tablist"
        aria-label="Reactions"
        row
        pad="lg"
        inset="bar"
        gap="xs"
        align="stretch"
        place="shrink-0 overflow-x-auto"
      >
        {list.map(r => (
          <Chip
            key={r.emoji}
            onClick={() => setPicked(r.emoji)}
            as="tab"
            variant="reaction"
            plain
            on={r.emoji === current.emoji}
            label={reactionAria(r)}
            place="shrink-0"
          >
            <span aria-hidden className={emojiCls}>
              {r.emoji}
            </span>
            <span aria-hidden>{r.count}</span>
          </Chip>
        ))}
      </Inset>
      <Inset
        role="tabpanel"
        aria-label={`${current.emoji} reacted by ${peopleText(current.count)}`}
        as="ul"
        pad="sm"
        border="top"
        look="min-h-24"
        place="overflow-y-auto overscroll-contain"
      >
        {users === null && (
          <Inset as="li" pad="sm" text="sm" ink="muted">
            Loading reactions
          </Inset>
        )}
        {users?.length === 0 && (
          <Inset as="li" pad="sm" text="sm" ink="muted">
            Reactions unavailable
          </Inset>
        )}
        {users?.map(u => (
          <Surface as="li" key={u.username} pad="sm" gap="md" row tone="plain" radius="lg">
            <ShownAvatar user={u} server={server} size={32} />
            <span className="min-w-0 flex-1">
              <ReactorName user={u} server={server} />
              <Name
                of={handleName(u.username)}
                look="block truncate text-xs text-on-surface-variant"
              />
            </span>
          </Surface>
        ))}
        {more > 0 && (
          <Inset as="li" pad="sm" text="xs" ink="muted">
            And {more} more
          </Inset>
        )}
      </Inset>
    </Sheet>,
    document.body
  )
}

export function QuickReactions({ m: stored, anchor }: { m: Message; anchor: HTMLElement | null }) {
  const m = useShownReactions(stored)
  const top = useTopEmojis(3)
  const coarse = useMedia(COARSE_QUERY)
  const { toggleReaction: toggle, openReactPicker: openPicker } = useChat()
  const close = useStore(s => s.closeContextMenu)
  const full = reactionsFull(m)
  return (
    <Row gap="2xs" justify={coarse ? 'around' : 'start'}>
      {top.map(e => {
        const on = reacted(m, e)
        const blocked = !on && !canAddEmoji(m, e)
        return (
          <IconButton
            key={e}
            aria-disabled={blocked || undefined}
            onClick={() => {
              if (blocked) return
              close()
              toggle(m, e)
            }}
            glyph={e}
            label={notAName(`React with ${e}`)}
            tooltip={blocked ? fullTitle() : notAName(`React with ${e}`)}
            tone="tonal"
            size="xl"
            pressed={on}
          />
        )
      })}
      <IconButton
        icon={SmilePlus}
        label="Add reaction"
        tooltip={full ? fullTitle() : 'Add reaction'}
        aria-disabled={full || undefined}
        onClick={() => {
          if (full) return
          close()
          openPicker(m, anchor?.isConnected ? anchor : null)
        }}
        tone="tonal"
        size="xl"
      />
    </Row>
  )
}

export function ReactionPickerHost() {
  const picker = useStore(s => s.reactPicker)
  const close = useStore(s => s.closeReactPicker)
  const toggle = useStore(s => s.toggleReaction)
  if (!picker) return null
  return (
    <EmojiPicker
      anchor={picker.anchor?.isConnected ? picker.anchor : null}
      side="top"
      align="end"
      label="Add reaction"
      onPick={e => toggle(picker.message, e, false)}
      onClose={close}
    />
  )
}

export const rowAt = (x: number, y: number) => {
  const hit = document.elementFromPoint(x, y)
  const row = hit instanceof Element ? hit.closest('[data-mid]') : null
  return row instanceof HTMLElement ? row : null
}
