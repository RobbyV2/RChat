import { createStore } from 'zustand/vanilla'
import { network, type NetworkState, type ProxyEvent } from './network'

type Status = {
  enabled: boolean
  canPause: boolean
  issue: ProxyEvent | null
}

export const networkStatus = createStore<Status>(() => ({
  enabled: false,
  canPause: false,
  issue: null,
}))

export function syncNetwork(state: NetworkState) {
  networkStatus.setState({
    enabled: state.enabled,
    canPause: !!state.settings && !state.systemOnly,
    issue: state.held ? { kind: 'held', why: state.held } : null,
  })
}

export function showNetwork(event: ProxyEvent) {
  const { issue } = networkStatus.getState()
  if (event.kind === 'changed' || event.kind === 'reroute') return
  if (issue?.kind === 'held' && event.kind !== 'held') return
  if (event.kind === 'ok' && (issue?.kind === 'blocked' || issue?.kind === 'previewsOff')) return
  networkStatus.setState({ issue: event.kind === 'ok' ? null : event })
}

export const setPaused = async (paused: boolean) => syncNetwork(await network.pause(paused))

// A paused shell already refuses every non-local connection. Hold API requests
// before dispatch as well, and stop waiting immediately when their owner cancels.
export function waitForNetwork(url: string, signal?: AbortSignal | null) {
  const held = () => networkStatus.getState().issue?.kind === 'held'
  if (!held()) return
  try {
    if (['localhost', '127.0.0.1', '[::1]'].includes(new URL(url).hostname)) return
  } catch {
    /* Relative API URLs belong to the current instance. */
  }
  return new Promise<void>((resolve, reject) => {
    const off = networkStatus.subscribe(() => {
      if (held()) return
      off()
      signal?.removeEventListener('abort', cancel)
      resolve()
    })
    const cancel = () => {
      off()
      reject(signal?.reason)
    }
    if (signal?.aborted) cancel()
    else signal?.addEventListener('abort', cancel, { once: true })
  })
}
