// A textarea keeps its selection when a composer action takes focus. Replacing that range
// in the field also places the caret before any text that followed it.
export function insertPlace(
  field: HTMLTextAreaElement | null,
  href: string,
  save: (text: string) => void
) {
  if (!field || !field.isConnected || field.disabled || field.readOnly) return false
  const { value, selectionStart, selectionEnd } = field
  const before = selectionStart > 0 && !/\s/.test(value[selectionStart - 1]) ? ' ' : ''
  const after = selectionEnd < value.length && !/\s/.test(value[selectionEnd]) ? ' ' : ''
  field.setRangeText(before + href + after, selectionStart, selectionEnd, 'end')
  save(field.value)
  field.focus({ preventScroll: true })
  return true
}
