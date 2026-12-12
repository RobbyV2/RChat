// The app menu, title bar and settings follow one native subscription. Closing a view
// never cancels an update. A newer token can cancel an earlier, still-pending download.
import { latestUpdate, type UpdateAction, type UpdateStatus } from '../desktop_updates'
import { shell, shellError, watchUpdates, type Shell } from './desktop'

export type UpdateView = {
  state: UpdateStatus | null
  pending: number | null
  problem: string | null
  open: boolean
}

const empty: UpdateView = { state: null, pending: null, problem: null, open: false }

export function createUpdateFeed(
  source: Pick<Shell, 'update' | 'updateStatus'>,
  watch: typeof watchUpdates
) {
  const listeners = new Set<() => void>()
  let view = empty
  let stop: (() => void) | undefined
  const publish = (patch: Partial<UpdateView>) => {
    view = { ...view, ...patch }
    listeners.forEach(receive => receive())
  }
  const accept = (incoming: UpdateStatus) => {
    const state = view.state ? latestUpdate(view.state, incoming) : incoming
    if (state !== view.state) publish({ state, problem: null })
  }
  const failed = (e: unknown) => publish({ problem: shellError(e) })
  const refresh = async () => {
    try {
      const next = await source.updateStatus()
      if (!view.state || next.revision >= view.state.revision)
        publish({ state: next, problem: null })
    } catch (e) {
      failed(e)
    }
  }
  const subscribe = (receive: () => void) => {
    listeners.add(receive)
    if (!stop) stop = watch(accept, failed)
    return () => {
      listeners.delete(receive)
      if (listeners.size === 0) {
        stop?.()
        stop = undefined
      }
    }
  }
  const run = async (token: number, action: UpdateAction) => {
    if (view.state?.token !== token || view.pending === token) return
    publish({ pending: token, problem: null })
    try {
      accept(await source.update(token, action))
    } catch (e) {
      // A cancelled request can reject after its successor completed.
      if (view.state?.token !== token) return
      await refresh()
      if (view.state?.token === token) failed(e)
    } finally {
      if (view.pending === token) publish({ pending: null })
    }
  }
  return {
    subscribe,
    read: () => view,
    server: () => empty,
    show: () => publish({ open: true }),
    close: () => publish({ open: false }),
    refresh,
    run,
  }
}

export const updates = createUpdateFeed(shell, watchUpdates)
