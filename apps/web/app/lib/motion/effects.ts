// Each effect has one choreography. The effects runtime hands the matching
// player to the caller after checking motion, power and frame budget.
export const effectPlayers = { eggs: rotate, moments: sent, trail: spark, party }

function rotate(target: HTMLElement, angle: number, duration: number) {
  const at = (n: number) => ({ rotate: `${n}deg` })
  // Leave the element's own transform (including a scroll position) alone.
  const frames =
    angle === 360
      ? [at(0), at(360)]
      : [at(0), { ...at(angle), offset: 0.035 }, { ...at(angle), offset: 0.965 }, at(0)]
  return target.animate(frames, { duration, easing: angle === 360 ? 'ease-in-out' : 'linear' })
}

function party(root: HTMLElement, duration: number) {
  // The hue is a typed angle. Without interpolation support leave the palette alone.
  if (
    !root.isConnected ||
    !root.animate ||
    typeof CSS === 'undefined' ||
    !CSS.supports('color', 'oklch(from red l c h)') ||
    !CSS.registerProperty
  )
    return
  const style = getComputedStyle(root)
  const primary = style.getPropertyValue('--color-primary')
  if (!primary || !style.getPropertyValue('--fx-party-hue')) return
  const color = `oklch(from ${primary} l c calc(h + var(--fx-party-hue)))`
  const drift = root.animate(
    [
      { '--fx-party-hue': '0deg', '--color-primary': color },
      { '--fx-party-hue': '360deg', '--color-primary': color },
    ],
    duration
  )
  return () => drift.cancel()
}

function spark(node: HTMLElement, x: number, y: number) {
  const at = (offset: number) => `${x - 6}px ${y + offset}px`
  return node.animate(
    [
      { opacity: 0, translate: at(0), scale: '0.6' },
      { opacity: 0.8, translate: at(2), scale: '1', offset: 0.3 },
      { opacity: 0, translate: at(12), scale: '0.5' },
    ],
    { duration: 450, easing: 'ease-out', fill: 'both' }
  )
}

function sent(element: HTMLButtonElement, icon: SVGSVGElement) {
  const timing = { duration: 1200, easing: 'ease-in-out' }
  return [
    icon.animate([{ rotate: '0deg' }, { rotate: '360deg' }], timing),
    element.animate(
      [
        { boxShadow: 'inset 0 0 0 transparent' },
        { boxShadow: 'inset 0 0 10px var(--color-on-primary)' },
        { boxShadow: 'inset 0 0 0 transparent' },
      ],
      timing
    ),
  ]
}
