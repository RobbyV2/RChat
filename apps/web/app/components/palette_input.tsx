'use client'

import { ChevronRight, CornerDownLeft, Search } from 'lucide-react'
import {
  useId,
  type ComponentProps,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
} from 'react'
import { resultIndex } from '../lib/choice_keys'
import { composing } from '../lib/keys'
import { Surface } from './layout'
import { usePaletteEditor } from './palette_focus'

// The editor and result icons have the same combined inset and label gap.
// These markers also give all three pickers the same focus ring and short-screen scroll pane.
export function PaletteInput({
  search = true,
  ...field
}: Omit<ComponentProps<'input'>, 'className'> & { search?: boolean }) {
  return (
    <Surface
      as="label"
      data-palette-editor
      pad="sm"
      inset="sides"
      gap="sm"
      tone="low"
      radius="lg"
      row
      place="flex-1"
    >
      {search && <Search size={18} aria-hidden className="shrink-0 text-primary" />}
      <input
        {...field}
        data-palette-input
        className="app-target min-h-11 min-w-0 flex-1 bg-transparent text-base outline-none placeholder:text-on-surface-variant"
      />
    </Surface>
  )
}

const optionLook = (active: boolean) =>
  active
    ? 'app-target min-h-11 forced-colors:outline-2 forced-colors:-outline-offset-2'
    : 'app-target min-h-11 hover:bg-surface-container-highest'

// Options use virtual focus. Even a click that keeps the palette open must leave the
// editor ready for typing. Touch scrolling and clicking a masked word still work.
const keepEditor = (event: MouseEvent) => {
  if (event.button === 0) event.preventDefault()
}

// Reserve the trailing column even before selection so moving through the list can't
// rewrap an option or shift its shortcut after the keyboard has scrolled it into view.
export function PaletteOption({
  id,
  itemId,
  active,
  disabled,
  next,
  onPick,
  onHover,
  children,
}: {
  id: string
  itemId?: string
  active: boolean
  disabled?: boolean
  next?: boolean
  onPick: () => void
  onHover: () => void
  children: ReactNode
}) {
  const Icon = next ? ChevronRight : CornerDownLeft
  return (
    <Surface
      id={id}
      role="option"
      aria-selected={active}
      data-palette-item={itemId}
      aria-disabled={disabled || undefined}
      onMouseDown={keepEditor}
      onClick={onPick}
      onMouseMove={onHover}
      row
      pad="md"
      inset="chip"
      gap="sm"
      tone={active ? 'primary' : 'plain'}
      radius="lg"
      text="sm"
      look={optionLook(active)}
      place="flex-1"
    >
      {children}
      <Icon
        size={16}
        aria-hidden
        className={!disabled && (next || active) ? 'shrink-0' : 'invisible shrink-0'}
      />
    </Surface>
  )
}

// All palette lists retain focus in the editor. Let native text selection, modifiers
// and composition run before interpreting navigation or submitting a command.
export function usePaletteInput(
  text: string,
  count: number | null,
  current: number,
  select: (index: number) => void,
  run: () => void,
  reveal?: (row: HTMLElement | null) => void
) {
  const listId = useId()
  const optionId = count && current >= 0 && current < count ? `${listId}-${current}` : undefined
  const { input, results, navigate } = usePaletteEditor(text, optionId)

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.defaultPrevented || composing(e) || e.metaKey || e.ctrlKey || e.shiftKey) return
    if (e.altKey) {
      if (e.key === 'Enter' && reveal && optionId) {
        e.preventDefault()
        if (!e.repeat) reveal(document.getElementById(optionId))
      }
      return
    }
    if (e.key === 'Enter') {
      e.preventDefault()
      if (!e.repeat) run()
      return
    }
    const next = resultIndex(e.key, current, count ?? 0)
    if (next !== null) {
      e.preventDefault()
      navigate(`${listId}-${next}`)
      select(next)
    }
  }
  const combo =
    count === null
      ? {}
      : {
          role: 'combobox',
          'aria-autocomplete': 'list' as const,
          'aria-expanded': true,
          'aria-controls': listId,
          'aria-activedescendant': optionId,
        }
  return {
    listId,
    results,
    field: {
      ...combo,
      ref: input,
      value: text,
      onKeyDown,
      autoComplete: 'off',
      autoCorrect: 'off',
      spellCheck: false,
      enterKeyHint: 'go' as const,
    },
  }
}
