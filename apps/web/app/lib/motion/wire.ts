// What joins the slot helpers the screens use (`play.ts`, `use_motion.ts`) to the engine, which
// loads only while animations are on. Nothing outside this folder imports it.
import type { PlaySlot, SlotId } from './slots'

export interface Player {
  // `behind`: the element lies behind the slot's own (a scrim, a blur) and only fades with it.
  enter(el: Element, slot: PlaySlot, behind?: boolean): void
  leave(el: Element, slot: PlaySlot, behind?: boolean): void
  change(el: Element, slot: PlaySlot, key: string | number): void
  // The items of the list `scope` glide to their places when their order changes; the call it
  // returns ends that.
  list(scope: Element, items: string): () => void
  stop(): void
}

const NONE: ReadonlySet<SlotId> = new Set()

let player: Player | null = null
let generation = 0
let live = NONE
let blurring = NONE
const watchers = new Set<() => void>()

export const playerNow = () => player

// A ref may outlive the account or policy that animated its entrance. Its
// cleanup cannot pass old content to the next player or keep the old player alive.
export function enterSlot(el: Element, slot: PlaySlot, behind: boolean) {
  if (!player) return
  const at = generation
  player.enter(el, slot, behind)
  return () => {
    if (generation === at) player?.leave(el, slot, behind)
  }
}

// The slots that move now: none while animations are off or reduced, fewer once the tab runs
// late. Backdrops blur for the same slots until the tab runs late at all.
export const liveNow = () => live
export const blurringNow = () => blurring

export const watchLive = (changed: () => void) => {
  watchers.add(changed)
  return () => void watchers.delete(changed)
}

export const setLive = (
  plays: ReadonlySet<SlotId> | null,
  blurs: ReadonlySet<SlotId> | null = plays
) => {
  live = plays ?? NONE
  blurring = blurs ?? NONE
  for (const w of [...watchers]) w()
}

// The lists in the page whose items glide, whichever player runs.
const lists = new Map<Element, { items: string; off: (() => void) | null }>()

// `scope` is such a list from now until the call this returns.
export const addList = (scope: Element, items: string) => {
  lists.get(scope)?.off?.()
  const list = { items, off: player?.list(scope, items) ?? null }
  lists.set(scope, list)
  return () => {
    if (lists.get(scope) !== list) return
    lists.delete(scope)
    list.off?.()
  }
}

// Puts `make`'s player in place of the one running, which stops first, so what the new one
// tells the page is not undone.
export const setPlayer = (make: (() => Player) | null) => {
  generation++
  player?.stop()
  player = null
  for (const list of lists.values()) list.off = null
  if (!make) {
    setLive(null)
    return
  }
  const next = make()
  player = next
  for (const [scope, list] of lists) list.off = next.list(scope, list.items)
}
