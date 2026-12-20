import { createStore } from 'zustand/vanilla'
import { network, type NetworkState, type ProxyEvent } from './network'

type Status = {
  enabled: boolean
  canPause: boolean
  issue: ProxyEvent | null
  androidShared: boolean
  held: boolean
}

export const networkStatus = createStore<Status>(() => ({
  enabled: false,
  canPause: false,
  issue: null,
  androidShared: false,
  held: false,
}))

export function syncNetwork(state: NetworkState) {
  networkStatus.setState({
    enabled: state.enabled,
    canPause: !!state.settings && !state.systemOnly,
    androidShared: !!state.androidShared,
    held: !!state.held,
    issue: state.held
      ? { kind: 'held', why: state.held }
      : state.androidShared
        ? { kind: 'androidShared' }
        : null,
  })
}

export function showNetwork(event: ProxyEvent) {
  const { issue, androidShared, held } = networkStatus.getState()
  if (event.kind === 'changed' || event.kind === 'reroute') return
  if (held && event.kind !== 'held') return
  if (event.kind === 'ok' && (issue?.kind === 'blocked' || issue?.kind === 'previewsOff')) return
  // An unavailable engine may be required for just one hidden service or
  // exception. Its failed connection must not suspend unrelated accounts.
  networkStatus.setState({
    held: held || (event.kind === 'held' && event.why !== 'engine'),
    issue: event.kind === 'ok' ? (androidShared ? { kind: 'androidShared' } : null) : event,
  })
}

export function dismissNetworkNotice() {
  networkStatus.setState(state => ({
    issue: state.androidShared ? { kind: 'androidShared' } : null,
  }))
}

export const setPaused = async (paused: boolean) => syncNetwork(await network.pause(paused))

// A paused shell already refuses every non-local connection. Hold API requests
// before dispatch as well, and stop waiting immediately when their owner cancels.
export function waitForNetwork(url: string, signal?: AbortSignal | null) {
  const held = () => networkStatus.getState().held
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
