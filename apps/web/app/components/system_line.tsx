'use client'

import { useRef, type KeyboardEvent, type ReactNode } from 'react'
import { focusComposerOf, holdTabStop, moveRowFocus, releaseRowFocus } from '../lib/row_focus'
import { rowKeyAct } from '../lib/row_keys'
import { useChat } from '../lib/place/use_chat'
import { reactionsFull } from '../lib/reactions'
import type { Message } from '../lib/types'
import { longPress } from './context_menu'
import { Inset, Stack } from './layout'
import { AddReactionChip, ReactionBar } from './reactions'

export interface LineReactions {
  m: Message
  canReact?: boolean
  canUnreact?: boolean
}

// Keep the original menu on notices that have one. A call or a peer membership line opens
// just the picker, so it never acquires the actions of a post.
export function LineInset({
  reactions,
  onMenu,
  press,
  icon,
  children,
  ...data
}: {
  reactions?: LineReactions
  onMenu?: (x: number, y: number) => void
  press?: ReturnType<typeof longPress>
  icon: ReactNode
  children: ReactNode
  'data-system'?: string
  'data-call-row'?: boolean
}) {
  const ref = useRef<HTMLElement>(null)
  const { openReactPicker } = useChat()
  const standalone = reactions?.canReact && !reactions.m.reactions?.length
  const menu =
    onMenu ??
    (reactions?.canReact && !reactionsFull(reactions.m)
      ? () => openReactPicker(reactions.m, ref.current)
      : undefined)
  const onKey = (e: KeyboardEvent<HTMLElement>) => {
    const row = e.currentTarget
    if (row !== e.target) return
    const act = rowKeyAct(e)
    if (act?.kind === 'move') moveRowFocus(row, act.to)
    else if (act?.kind === 'leave') focusComposerOf(row)
    else if (act?.kind === 'react' && reactions?.canReact) {
      if (standalone) openReactPicker(reactions.m, row)
      else row.querySelector<HTMLButtonElement>('[data-add-reaction]')?.click()
    } else if (act?.kind === 'menu' && menu) {
      const { left, top } = row.getBoundingClientRect()
      menu(left + 24, top + 24)
    } else return
    e.preventDefault()
    e.stopPropagation()
  }
  return (
    <Inset
      {...data}
      {...(press ?? (menu && longPress(menu)))}
      ref={ref}
      data-row-focus=""
      tabIndex={-1}
      onKeyDown={onKey}
      onFocus={e => {
        if (e.target === e.currentTarget) holdTabStop(e.currentTarget)
      }}
      onBlur={e => {
        if (e.target === e.currentTarget && e.relatedTarget) releaseRowFocus(e.currentTarget)
      }}
      row
      pad="md"
      inset="sides"
      gap="md"
      look="group hover:bg-surface-container-low -outline-offset-2 focus-visible:outline-2 focus-visible:outline-primary"
    >
      {/* The shortcut shares the line's padding. Touch uses the row's long-press menu. */}
      <Inset row pad="2xs" inset="ends" gap="md" align="start" place="min-w-0 flex-1">
        {icon}
        <Stack gap="2xs" place="min-w-0 flex-1" look="wrap-anywhere">
          {children}
          {!!reactions?.m.reactions?.length && (
            <ReactionBar
              m={reactions.m}
              canReact={!!reactions.canReact}
              canRemove={!!reactions.canUnreact}
            />
          )}
        </Stack>
      </Inset>
      {standalone && <AddReactionChip m={reactions.m} standalone />}
    </Inset>
  )
}
