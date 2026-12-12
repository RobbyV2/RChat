import type { Cancel } from '../clock'

export interface EditorSlot {
  used(): void
  draining(): void
  release(): void
}

interface Waiting {
  start(slot: EditorSlot): void
  evict(): void
}

interface Occupant {
  evict: (() => void) | null
}

// One pool per tab. An editor that is draining still holds its memory and its slot.
// Map insertion order is the order of use, oldest first.
export function editorSlots(limit = 4) {
  if (!Number.isInteger(limit) || limit < 1 || limit > 16) throw new RangeError()
  const queue = new Map<object, Waiting>()
  const active = new Map<object, Occupant>()
  let busy = false

  function schedule() {
    if (busy) return
    busy = true
    try {
      for (const [field, waiting] of queue) {
        if (active.has(field)) continue
        if (active.size === limit) {
          const occupants = [...active.values()]
          const closing = occupants.filter(value => !value.evict).length
          if (closing >= queue.size) break
          const oldest = occupants.find(value => value.evict)
          if (!oldest?.evict) break
          const evict = oldest.evict
          oldest.evict = null
          evict()
          // A synchronous eviction can close a field, change accounts or
          // replace the request while the scheduler is already running.
          if (active.size === limit || queue.get(field) !== waiting) continue
        }
        queue.delete(field)
        const occupant: Occupant = { evict: waiting.evict }
        active.set(field, occupant)
        const holds = () => active.get(field) === occupant
        const slot: EditorSlot = {
          used() {
            if (!holds() || !occupant.evict) return
            active.delete(field)
            active.set(field, occupant)
          },
          draining() {
            if (holds()) occupant.evict = null
          },
          release() {
            if (!holds()) return
            active.delete(field)
            schedule()
          },
        }
        try {
          waiting.start(slot)
        } catch (error) {
          slot.release()
          throw error
        }
      }
    } finally {
      busy = false
    }
  }

  return {
    get occupied() {
      return active.size
    },
    get waiting() {
      return queue.size
    },
    enter(field: object, waiting: Waiting): Cancel {
      if (queue.has(field)) throw new TypeError('Field already queued')
      queue.set(field, waiting)
      schedule()
      return () => {
        if (queue.get(field) === waiting) queue.delete(field)
      }
    },
  }
}

export type EditorSlots = ReturnType<typeof editorSlots>
