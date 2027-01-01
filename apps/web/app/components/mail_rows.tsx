'use client'

import {
  useId,
  useLayoutEffect,
  useRef,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
} from 'react'
import { registerAppActions } from '../lib/actions'
import { openActionMenu } from '../lib/actions/menu'
import type { MailCommand, MailCommands } from '../lib/actions/mail_rows'
import { useAccount } from '../lib/client/react'
import type { RowPicker } from '../lib/row_selection'
import { Tick } from './controls'
import { longPress } from './context_menu'
import { useDrag } from './drag'
import { Row, Surface } from './layout'

type Destination = { id: string; label: ReactNode; drop(): void }
export interface MailOperations {
  commands: MailCommands
  folders: Destination[]
}

const shortcuts: Record<string, readonly MailCommand[]> = {
  e: ['archive', 'restore'],
  Delete: ['trash'],
  r: ['read'],
  s: ['star', 'unstar'],
  p: ['pin', 'unpin'],
  m: ['mute', 'unmute'],
  v: ['move'],
}

// A mailbox may be a small popover with no folder column. Offer the same
// destinations over the list while dragging, without shifting its rows.
export function FilingTargets({
  group,
  operations,
}: {
  group: string
  operations(id: string): MailOperations
}) {
  const key = useDrag(s => (s.group === group ? s.key : null))
  const tray = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const el = tray.current
    if (!el) return
    const rail = el.closest('[data-drag-scope]')?.querySelectorAll<HTMLElement>('[data-mail-drop]')
    el.hidden = !!rail && [...rail].some(target => target.getClientRects().length > 0)
  }, [key])
  if (!key) return null
  const { folders } = operations(key)
  if (!folders.length) return null
  return (
    <div ref={tray} className="sticky top-0 z-popover h-0" data-filing-targets="">
      <Surface pad="xs" radius="lg" elevation={2} place="max-h-48 overflow-y-auto">
        <Row gap="2xs" wrap>
          {folders.map(({ id, label }) => (
            <Surface
              key={id}
              data-mail-tray-drop={id}
              pad="sm"
              inset="bar"
              radius="md"
              tone="base"
              align="center"
              justify="center"
              place="min-w-0 grow"
              look="min-h-11 wrap-anywhere"
              text="sm"
            >
              {label}
            </Surface>
          ))}
        </Row>
      </Surface>
    </div>
  )
}

export function useMailRows(
  picker: RowPicker,
  operations: (ids: readonly string[]) => MailOperations,
  kind: 'letter' | 'notification',
  revision: string,
  busy = false
) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const group = useId()
  const generation = useRef<AbortController | null>(null)
  const selection = JSON.stringify(picker.selected)
  useLayoutEffect(() => {
    const controller = new AbortController()
    generation.current = controller
    return () => controller.abort()
  }, [revision, picker.ids, selection, busy, session])
  const live = () => !busy && !session.aborted && !generation.current?.signal.aborted
  const eligible = picker.index
  const selected = operations(picker.selected)
  const forRow = (id: string) => (picker.keys.has(id) ? selected : operations([id]))
  const item = (id: string) => ({
    'data-mail-item': id,
    'data-mail-selected': picker.keys.has(id) ? '' : undefined,
  })
  const desc = (id: string) => group + '-' + eligible.get(id)
  const check = (id: string, tabIndex?: number) => {
    if (!eligible.has(id)) return null
    const checked = picker.keys.has(id)
    return (
      <Tick
        compact
        row={kind === 'notification'}
        checked={checked}
        tabIndex={tabIndex}
        label={kind === 'letter' ? 'Select letter' : 'Select notification'}
        aria-describedby={desc(id)}
        disabled={busy || (!checked && picker.keys.size >= picker.limit)}
        onClick={e => picker.toggle(id, e)}
      />
    )
  }
  const row = (id: string, open: () => void, singleMenu?: (x: number, y: number) => void) => {
    if (!eligible.has(id))
      return { ...(singleMenu ? longPress(singleMenu) : {}), 'data-mail-open': id, onClick: open }
    const chosen = picker.keys.has(id)
    const show = (x: number, y: number) => {
      const lifetime = generation.current?.signal
      if (!lifetime || !live()) return
      if (singleMenu && (!chosen || picker.keys.size === 1)) return singleMenu(x, y)
      registerAppActions()
      openActionMenu(
        x,
        y,
        {
          kind: 'mail_rows',
          noun: kind,
          lifetime,
          commands: {
            ...(!chosen || picker.keys.size === 1 ? { open } : {}),
            ...(chosen
              ? { unselect: () => picker.toggle(id) }
              : { select: () => picker.toggle(id) }),
            ...forRow(id).commands,
          },
        },
        {},
        account
      )
    }
    // A long list can have many custom destinations. Materialize that menu
    // only for the row being acted on, and bind the drag to its starting view.
    let version: AbortSignal | undefined
    let destinations: Destination[] | undefined
    const destination = (zone: string) => {
      if (!live() || !version || version.aborted) return
      destinations ??= forRow(id).folders
      return destinations.find(f => f.id === zone)
    }
    const drag = !busy
      ? {
          group,
          key: id,
          filing: {
            count: chosen ? picker.keys.size : 1,
            accepts: (zone: string) => !!destination(zone),
          },
          onDrop: ({ zone }: { zone: string }) => {
            destination(zone)?.drop()
          },
        }
      : undefined
    return {
      ...longPress(show, drag),
      onPointerDownCapture: () => {
        version = generation.current?.signal
      },
      onTouchStartCapture: () => {
        version = generation.current?.signal
      },
      id: desc(id),
      'data-mail-open': id,
      onClick: (e: MouseEvent<HTMLElement>) => {
        if (!live()) return
        if (e.shiftKey || e.metaKey || e.ctrlKey || picker.picking) picker.toggle(id, e)
        else {
          picker.remember(id)
          open()
        }
      },
    }
  }
  const keyDown = (e: KeyboardEvent<HTMLElement>) => {
    const target = e.target
    if (
      !live() ||
      e.defaultPrevented ||
      e.nativeEvent.isComposing ||
      e.altKey ||
      !(target instanceof HTMLElement) ||
      !e.currentTarget.contains(target) ||
      target.closest(
        'input, textarea, select, [contenteditable], [role=menu], [role=listbox], [data-reply-spoiler]'
      )
    )
      return
    const element = target.closest<HTMLElement>('[data-mail-item]')
    const id = element?.dataset.mailItem
    const mod = e.ctrlKey || e.metaKey
    const key = e.key.length === 1 ? e.key.toLowerCase() : e.key
    if (mod && key === 'a' && picker.ids.length) {
      if (e.shiftKey) picker.close()
      else picker.selectAll()
    } else if (mod) return
    else if (key === 'Escape' && picker.picking) picker.close()
    else if (!id || !element || !eligible.has(id)) return
    else if (key === 'ContextMenu' || (key === 'F10' && e.shiftKey)) {
      const button = element.querySelector<HTMLElement>('[data-mail-open]')
      if (!button) return
      const box = button.getBoundingClientRect()
      button.dispatchEvent(
        new MouseEvent('contextmenu', {
          bubbles: true,
          cancelable: true,
          clientX: box.left,
          clientY: box.bottom,
        })
      )
    } else if (!target.closest('[data-mail-open], [role=checkbox]')) return
    else if (key === ' ') {
      if (!e.repeat) picker.toggle(id, e)
    } else if (['ArrowDown', 'ArrowUp', 'Home', 'End', 'j', 'k'].includes(key)) {
      const at = eligible.get(id)!
      const index =
        key === 'Home'
          ? 0
          : key === 'End'
            ? picker.ids.length - 1
            : at + (key === 'ArrowUp' || key === 'k' ? -1 : 1)
      const next = picker.ids[index]
      if (next) {
        if (e.shiftKey) picker.toggle(next, e, id)
        const dest = document.getElementById(desc(next))
        const tick = dest
          ?.closest('[data-mail-item]')
          ?.querySelector<HTMLButtonElement>('[role=checkbox]:enabled')
        const button =
          target.closest('[role=checkbox]') && tick
            ? tick
            : (dest?.querySelector<HTMLElement>('button') ?? dest)
        button?.focus({ preventScroll: true })
        button?.scrollIntoView({ block: 'nearest' })
      }
    } else {
      const choices = shortcuts[key]
      if (!choices || e.shiftKey) return
      const { commands } = forRow(id)
      const cmd = choices.map(op => commands[op]).find(Boolean)
      if (!cmd) return
      if (!e.repeat) cmd()
    }
    e.preventDefault()
    e.stopPropagation()
  }
  return { picking: picker.picking, item, row, check, keyDown, group, forRow, selected }
}
