import { create } from 'zustand'
import { int, obj } from './schema'
import { defineSetting, versioned } from './settings'

// Where the cards of incoming calls sit in the app's window: under its top, or where the
// person dragged them. The place is this device's.

export interface CardPlace {
  x: number
  y: number
}

export interface Box {
  width: number
  height: number
}

const stored = obj({ x: int({ min: 0, max: 100_000 }), y: int({ min: 0, max: 100_000 }) }).map(
  (r): CardPlace | null => ({ x: r.x, y: r.y })
)

export const CALL_CARD_PLACE = defineSetting<CardPlace | null>({
  scope: 'device',
  key: () => 'rchat_call_card',
  ...versioned<CardPlace | null>(1, stored, v => (v ? { x: v.x, y: v.y } : {}), null),
})

// `place` moved so that a card of `size` stays inside a window of `view`, below `top`.
export const placeInside = (place: CardPlace, size: Box, view: Box, top: number): CardPlace => ({
  x: Math.round(Math.min(Math.max(0, place.x), Math.max(0, view.width - size.width))),
  y: Math.round(Math.min(Math.max(top, place.y), Math.max(top, view.height - size.height))),
})

export const CARD_STEP = 16
export const CARD_FAR = 64

// Where an arrow key moves the card from `place` (`far`: with Shift); null for another key.
export const nudged = (place: CardPlace, key: string, far: boolean): CardPlace | null => {
  const by = far ? CARD_FAR : CARD_STEP
  switch (key) {
    case 'ArrowLeft':
      return { x: place.x - by, y: place.y }
    case 'ArrowRight':
      return { x: place.x + by, y: place.y }
    case 'ArrowUp':
      return { x: place.x, y: place.y - by }
    case 'ArrowDown':
      return { x: place.x, y: place.y + by }
    default:
      return null
  }
}

interface CardState {
  // Null: under the top of the app.
  place: CardPlace | null
  loaded: boolean
  // Moves the cards without saving (a drag under way).
  move: (place: CardPlace) => void
  // Saves where they are.
  keep: () => void
  // Puts them back under the top of the app.
  reset: () => void
}

export const useCallCard = create<CardState>((set, get) => ({
  place: null,
  loaded: false,
  move: place => set({ place, loaded: true }),
  keep: () => {
    const { place } = get()
    if (place) CALL_CARD_PLACE.write(place)
  },
  reset: () => {
    CALL_CARD_PLACE.clear()
    set({ place: null, loaded: true })
  },
}))

// The place as saved, read on first use.
export const callCardPlace = (): CardPlace | null => {
  if (!useCallCard.getState().loaded)
    useCallCard.setState({ place: CALL_CARD_PLACE.read(), loaded: true })
  return useCallCard.getState().place
}
