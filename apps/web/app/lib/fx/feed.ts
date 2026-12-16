// Where the hosted and peer pipelines say that something was delivered. The effects tab
// listens while it exists; with no listener an event is never even built.
import type { FxDelivery, FxReaction } from './arrivals'

export interface FxListener {
  message(event: FxDelivery): void
  reaction(event: FxReaction): void
}

let listener: FxListener | null = null

export const fxFeed = {
  listen(next: FxListener) {
    listener = next
    return () => {
      if (listener === next) listener = null
    }
  },
  message(build: () => FxDelivery | null) {
    if (!listener) return
    const event = build()
    if (event) listener.message(event)
  },
  reaction(build: () => FxReaction | null) {
    if (!listener) return
    const event = build()
    if (event) listener.reaction(event)
  },
}
