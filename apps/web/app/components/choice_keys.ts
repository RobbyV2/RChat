'use client'

import { useState, type FocusEvent, type KeyboardEvent } from 'react'
import { choiceEntry, choiceIndex, type ChoiceAxis, type ChoiceOption } from '../lib/choice_keys'

// Only buttons participating in the nearest group take part. Native radio inputs, editing
// shortcuts, the IME, disabled choices and nested groups keep their own behavior.
function move(e: KeyboardEvent<HTMLElement>, role: 'radio' | 'tab') {
  if (
    e.defaultPrevented || e.nativeEvent.isComposing || e.shiftKey || e.altKey || e.ctrlKey ||
    e.metaKey || (!e.key.startsWith('Arrow') && e.key !== 'Home' && e.key !== 'End')
  ) return null
  const choice = `button[role="${role}"]`
  const container = role === 'tab' ? '[role="tablist"]' : '[role="radiogroup"]'
  const button = e.target instanceof Element ? e.target.closest(choice) : null
  const group = button?.closest(container)
  if (!group || !button || (role === 'radio' && group !== e.currentTarget)) return null
  const axis: ChoiceAxis = role === 'radio'
    ? 'both'
    : group.getAttribute('aria-orientation') === 'vertical' ? 'vertical' : 'horizontal'
  const available = [...group.querySelectorAll<HTMLButtonElement>(choice)].filter(
    item => item.closest(container) === group &&
      !item.matches(':disabled, [aria-disabled="true"]') &&
      !item.closest('[hidden], [inert], [aria-hidden="true"]') &&
      item.getClientRects().length > 0 && getComputedStyle(item).visibility === 'visible'
  )
  const from = available.findIndex(item => item === button)
  const to = choiceIndex(e.key, from, available.length, axis, getComputedStyle(group).direction === 'rtl')
  if (to === null) return null
  e.preventDefault()
  e.stopPropagation()
  const next = available[to]
  if (button === next) return null
  next.focus({ preventScroll: true })
  if (document.activeElement !== next) return null
  next.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
  return next
}

// The caller may already own the group's tab stops and keys.
export const tabKeys = (selected: boolean, owned: boolean) => owned ? {} : {
  tabIndex: selected ? 0 : -1,
  onKeyDown: (e: KeyboardEvent<HTMLButtonElement>) => move(e, 'tab')?.click(),
}

// Some choices perform a server action or dismiss a sheet. Explore those with arrows,
// commit with Space or Enter, and enter at the saved value next time.
export function useRadioKeys<T extends string | number | null>(
  options: readonly ChoiceOption<T>[],
  selected: T | undefined,
  automatic = false
) {
  const [exploring, setExploring] = useState<T>()
  const entry = choiceEntry(options, selected, automatic ? undefined : exploring)
  return {
    group: {
      onKeyDown: (e: KeyboardEvent<HTMLElement>) => {
        const next = move(e, 'radio')
        if (automatic) next?.click()
      },
      onBlur: (e: FocusEvent<HTMLElement>) => {
        if (!(e.relatedTarget instanceof Node) || !e.currentTarget.contains(e.relatedTarget))
          setExploring(undefined)
      },
    },
    item: (index: number) => ({
      onFocus: automatic ? undefined : () => setExploring(options[index].value),
      tabIndex: entry === index ? 0 : -1,
    }),
  }
}
