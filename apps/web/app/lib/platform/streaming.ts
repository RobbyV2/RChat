import type { Invoke } from './desktop'

// What the device does for a share of the screen while it runs. The desktop app raises its
// priority and keeps the display awake on Windows, and keeps a whole screen's capture alive
// there; elsewhere nothing.
export interface Streaming {
  // Starts working for a share (`screen`: of a whole screen) and returns its end, which does
  // nothing after the first call.
  hold(screen: boolean): () => void
}

export const noStreaming: Streaming = { hold: () => () => {} }

export const desktopStreaming = (invoke: Invoke): Streaming => ({
  hold: screen => {
    const held = invoke<number>('streaming_hold', { screen }).catch(() => null)
    let ended = false
    return () => {
      if (ended) return
      ended = true
      void held.then(id =>
        id === null ? undefined : invoke('streaming_release', { id }).catch(() => undefined)
      )
    }
  },
})
