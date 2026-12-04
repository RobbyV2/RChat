// The banners at the top of the screen: one line each about the app (an account notice, the
// connection, streamer mode), at most two at once.

export type BannerTone = 'neutral' | 'notice' | 'danger' | 'inverse'

// Banners a stack shows at once while it is closed.
export const BANNERS_SHOWN = 2

// How many of `count` banners show, and how many wait behind the control that shows them all.
export const bannerCount = (count: number, open: boolean) => {
  const shown = open ? count : Math.min(count, BANNERS_SHOWN)
  return { shown, more: count - shown }
}

// A banner of a stack: an urgent one (an alert) goes before the others, which keep the order
// they came in.
export interface BannerEntry {
  id: string
  urgent: boolean
}

// The banners of `order` a stack shows.
export const shownBanners = (order: readonly BannerEntry[], open: boolean) => {
  const ranked = [...order.filter(b => b.urgent), ...order.filter(b => !b.urgent)]
  return new Set(ranked.slice(0, open ? ranked.length : BANNERS_SHOWN).map(b => b.id))
}

// How long the connection is down before a banner says so.
export const OFFLINE_AFTER_MS = 5000

// The banners of a stack, as they mount and unmount, and whether the stack shows them all.
export interface BannerBook {
  add: (id: string, urgent: boolean) => () => void
  shown: (id: string) => boolean
  count: () => number
  open: () => boolean
  setOpen: (open: boolean) => void
  version: () => number
  subscribe: (changed: () => void) => () => void
}

export const bannerBook = (): BannerBook => {
  let order: BannerEntry[] = []
  let open = false
  let version = 0
  const listeners = new Set<() => void>()
  const tell = () => {
    version += 1
    listeners.forEach(changed => changed())
  }
  return {
    add: (id, urgent) => {
      order = [...order, { id, urgent }]
      tell()
      return () => {
        order = order.filter(entry => entry.id !== id)
        if (order.length <= BANNERS_SHOWN) open = false
        tell()
      }
    },
    // A banner not counted yet shows: it is counted before the screen is drawn.
    shown: id => !order.some(entry => entry.id === id) || shownBanners(order, open).has(id),
    count: () => order.length,
    open: () => open,
    setOpen: next => {
      open = next
      tell()
    },
    version: () => version,
    subscribe: changed => {
      listeners.add(changed)
      return () => void listeners.delete(changed)
    },
  }
}
