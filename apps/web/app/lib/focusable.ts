// Keyboard controls and panels share these DOM queries without observing overlay state.
export function visibleControl(element: Element | null): element is HTMLElement {
  return (
    element instanceof HTMLElement &&
    element.isConnected &&
    !element.matches(':disabled, input[type="hidden"]') &&
    !element.closest('[hidden], [inert], [aria-hidden="true"]') &&
    element.getClientRects().length > 0 &&
    getComputedStyle(element).visibility === 'visible'
  )
}

const CANDIDATES = [
  'a[href]',
  'button',
  'input',
  'select',
  'textarea',
  'summary',
  'audio[controls]',
  'video[controls]',
  'iframe',
  '[contenteditable]:not([contenteditable="false"])',
  '[tabindex]',
].join(',')

// Named native radios are a single stop within a form. Buttons implementing ARIA groups
// already expose just their active choice. A soft-disabled control can still explain itself.
export function tabStops(root: HTMLElement): HTMLElement[] {
  const radios = new Map<HTMLFormElement | null, Map<string, HTMLInputElement>>()
  const candidates = [...root.querySelectorAll<HTMLElement>(CANDIDATES)].filter(element => {
    const editor =
      element.isContentEditable &&
      !element.hasAttribute('tabindex') &&
      !element.parentElement?.isContentEditable
    if ((element.tabIndex < 0 && !editor) || !visibleControl(element)) return false
    if (element instanceof HTMLInputElement && element.type === 'radio' && element.name) {
      let form = radios.get(element.form)
      if (!form) {
        form = new Map()
        radios.set(element.form, form)
      }
      if (element.checked || !form.has(element.name)) form.set(element.name, element)
    }
    return true
  })
  const stops =
    radios.size === 0
      ? candidates
      : candidates.filter(
          element =>
            !(element instanceof HTMLInputElement && element.type === 'radio' && element.name) ||
            radios.get(element.form)?.get(element.name) === element
        )
  // A positive tabindex comes before the normal tab order, in ascending order.
  const priority = (element: HTMLElement) =>
    element.tabIndex > 0 ? element.tabIndex : Number.MAX_SAFE_INTEGER
  if (stops.some(element => element.tabIndex > 0)) stops.sort((a, b) => priority(a) - priority(b))
  return stops
}
