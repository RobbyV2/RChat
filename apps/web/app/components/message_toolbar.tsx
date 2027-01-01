'use client'

import { useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react'
import { MoreHorizontal, SmilePlus, type LucideIcon } from 'lucide-react'
import { useChat } from '../lib/place/use_chat'
import type { Message } from '../lib/types'
import { fullTitle, canAddEmoji, reacted, reactionsFull } from '../lib/reactions'
import { EmojiPicker, useTopEmojis } from './emoji_picker'
import { useShownReactions } from './reactions'
import { time } from '../lib/platform/time'
import { messageToolbarLook } from '../lib/controls'
import { IconButton } from './controls'
import { look } from '../lib/motion/play'
import { type Label, notAName } from '../lib/names'
import { useDisplay } from '../lib/display_store'
import { useShiftHeld, watchShift } from '../lib/shift_key'
import { toolbarParts } from '../lib/double_click'
import type { ContextMenuItem } from '../lib/store_types'

// It straddles the row's top edge, so a pointer moving up from the row reaches it before leaving.
// Holding Shift can add more actions than a narrow thread can fit.
const messageToolbarCls = `${messageToolbarLook} max-w-5/6 overflow-x-auto overscroll-x-contain`

export interface ToolbarAction {
  key: string
  label: Label
  icon: LucideIcon
  onClick: (e: ReactMouseEvent<HTMLButtonElement>) => void
  danger?: boolean
}

export function MessageToolbar({
  m: stored,
  react,
  actions,
  onMore,
  extras,
}: {
  m: Message
  react: boolean
  actions: ToolbarAction[]
  onMore?: (x: number, y: number) => void
  // The menu's rows the bar adds while Shift is held.
  extras?: () => ContextMenuItem[]
}) {
  const m = useShownReactions(stored)
  const top = useTopEmojis(3)
  const { toggleReaction: toggle } = useChat()
  const addRef = useRef<HTMLButtonElement>(null)
  const keyboard = useRef(false)
  const [open, setOpen] = useState(false)
  const quickOn = useDisplay(s => s.display.toolbarReactions)
  const moreOnly = useDisplay(s => s.display.toolbarMoreOnly)
  const shift = useShiftHeld(s => s.held)
  useEffect(watchShift, [])
  const shown = react || actions.length > 0 || !!onMore
  if (!shown) return null
  const full = reactionsFull(m)
  const {
    all,
    quick,
    extras: wanted,
  } = toolbarParts({
    moreOnly,
    quickOn,
    shift,
    hasMore: !!onMore,
  })
  const more = wanted && extras ? extras() : []
  return (
    <div data-toolbar-area="">
      <div>
        <div
          role="toolbar"
          aria-label="Message actions"
          data-toolbar
          data-open={open ? '' : undefined}
          {...look('toolbar.hover')}
          className={messageToolbarCls}
        >
          {react && all && (
            <>
              {quick &&
                top.map(e => {
                  const blocked = !canAddEmoji(m, e)
                  return (
                    <IconButton
                      key={e}
                      data-quick=""
                      aria-disabled={blocked || undefined}
                      onClick={() => {
                        if (!blocked) toggle(m, e)
                      }}
                      glyph={e}
                      label={notAName(`React with ${e}`)}
                      tooltip={blocked ? fullTitle() : notAName(`React with ${e}`)}
                      shape="square"
                      pressed={reacted(m, e)}
                    />
                  )
                })}
              {quick && <span aria-hidden data-quick="" className="h-5 w-px bg-outline-variant" />}
              <IconButton
                icon={SmilePlus}
                label="Add reaction"
                tooltip={full ? fullTitle() : 'Add reaction'}
                ref={addRef}
                aria-disabled={full || undefined}
                aria-expanded={open}
                onClick={e => {
                  if (full && !open) return
                  keyboard.current = e.detail === 0
                  setOpen(o => !o)
                }}
                shape="square"
                aria-haspopup="dialog"
              />
            </>
          )}
          {all &&
            actions.map(a => (
              <IconButton
                data-spare={a.key === 'reply' ? undefined : ''}
                icon={a.icon}
                label={a.label}
                key={a.key}
                onClick={a.onClick}
                shape="square"
                tone={a.danger ? 'danger' : 'plain'}
              />
            ))}
          {more
            .flatMap(({ icon, label, action, danger }) =>
              icon ? [{ icon, label, action, danger }] : []
            )
            .map(item => (
              <IconButton
                key={item.label}
                icon={item.icon}
                label={notAName(item.label)}
                onClick={() => item.action?.()}
                shape="square"
                tone={item.danger ? 'danger' : 'plain'}
              />
            ))}
          {onMore && (
            <IconButton
              icon={MoreHorizontal}
              label="More"
              aria-haspopup="menu"
              onClick={e => {
                const r = e.currentTarget.getBoundingClientRect()
                onMore(r.left, r.bottom + 4)
              }}
              shape="square"
            />
          )}
          {open && (
            <EmojiPicker
              anchor={addRef.current}
              side="bottom"
              align="end"
              label="Add reaction"
              onPick={e => toggle(m, e, false)}
              onClose={() => {
                setOpen(false)
                if (keyboard.current) time().frame(() => addRef.current?.focus())
              }}
            />
          )}
        </div>
      </div>
    </div>
  )
}
