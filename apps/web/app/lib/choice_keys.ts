// Keyboard navigation of a group of choices. Each group is entered once with Tab.
// Left/right follow the visual order. A horizontal tab strip leaves up/down to the page.
export type ChoiceAxis = 'horizontal' | 'vertical' | 'both'

export function choiceIndex(
  key: string,
  from: number,
  count: number,
  axis: ChoiceAxis,
  rtl = false
): number | null {
  if (!count) return null
  if (key === 'Home') return 0
  if (key === 'End') return count - 1
  let step = 0
  if (axis !== 'vertical') {
    if (key === 'ArrowRight') step = rtl ? -1 : 1
    if (key === 'ArrowLeft') step = rtl ? 1 : -1
  }
  if (axis !== 'horizontal') {
    if (key === 'ArrowDown') step = 1
    if (key === 'ArrowUp') step = -1
  }
  if (!step) return null
  if (from < 0 || from >= count) return step > 0 ? 0 : count - 1
  return (from + step + count) % count
}

// A combobox retains its input caret shortcuts, including Home and End. Page
// keys stop at the edge while single steps can wrap around the results.
export function resultIndex(key: string, from: number, count: number, page = 8) {
  if (count <= 0) return null
  if (key === 'PageUp') return Math.max(0, from - page)
  if (key === 'PageDown') return Math.min(count - 1, from + page)
  if (key === 'ArrowUp' || key === 'ArrowDown') return choiceIndex(key, from, count, 'vertical')
  return null
}

export type ChoiceOption<T> = { value: T; disabled?: boolean }

export interface ChoiceProps<T extends string | number | null> {
  label: string
  value: T | undefined
  options: readonly (ChoiceOption<T> & { label: string })[]
  onChange: (value: T) => void
}

// A disabled or missing selection cannot serve as the group's entry point. If the
// option being explored disappears, fall back to the saved selection.
export function choiceEntry<T>(
  options: readonly ChoiceOption<T>[],
  selected: T | undefined,
  exploring?: T
) {
  if (exploring !== undefined) {
    const index = options.findIndex(o => !o.disabled && o.value === exploring)
    if (index >= 0) return index
  }
  const current = options.findIndex(o => !o.disabled && o.value === selected)
  return current < 0 ? options.findIndex(o => !o.disabled) : current
}
