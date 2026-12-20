import { cell, derived, type Live } from '../place/live'
import { network, type NetworkState, type ProxyEvent } from './network'

type Status = {
  enabled: boolean
  canPause: boolean
  issue: ProxyEvent | null
  androidShared: boolean
  held: boolean
}

const status = cell<Status>({
  enabled: false,
  canPause: false,
  issue: null,
  androidShared: false,
  held: false,
})

export const networkStatus: Live<Status> = status
export const networkIssue = derived(networkStatus, state => state.issue)

export function syncNetwork(state: NetworkState) {
  status.set({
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
  const current = networkStatus.get()
  const { issue, androidShared, held } = current
  if (event.kind === 'changed' || event.kind === 'reroute') return
  if (held && event.kind !== 'held') return
  if (event.kind === 'ok' && (issue?.kind === 'blocked' || issue?.kind === 'previewsOff')) return
  // An unavailable engine may be required for just one hidden service or
  // exception. Its failed connection must not suspend unrelated accounts.
  status.set({
    ...current,
    held: held || (event.kind === 'held' && event.why !== 'engine'),
    issue: event.kind === 'ok' ? (androidShared ? { kind: 'androidShared' } : null) : event,
  })
}

export function dismissNetworkNotice() {
  status.set(state => ({
    ...state,
    issue: state.androidShared ? { kind: 'androidShared' } : null,
  }))
}

export const setPaused = async (paused: boolean) => syncNetwork(await network.pause(paused))

// A paused shell already refuses every non-local connection. Hold API requests
// before dispatch as well, and stop waiting immediately when their owner cancels.
export function waitForNetwork(url: string, signal?: AbortSignal | null) {
  const held = () => networkStatus.get().held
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
