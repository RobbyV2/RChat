import type { Session } from '../session'
import type { ServerCtx } from './context'

export type Pending<T> = Map<string, T & { cancel: () => void }>

// A reconnect can repeat an ownership request while the old session is closing.
// Each timer and close listener belongs only to the request that installed it.
export function offer<T extends { s: Session }>(
  cx: ServerCtx,
  pending: Pending<T>,
  key: string,
  ask: T
) {
  pending.get(key)?.cancel()
  const drop = () => {
    if (pending.get(key) === entry) {
      take(pending, key)
      cx.changed('')
    }
  }
  const stop = ask.s.onClose(drop)
  const timer = cx.clock.set(drop, cx.local.server.coOwnerMs)
  const entry = {
    ...ask,
    cancel() {
      stop?.()
      cx.clock.clear(timer)
    },
  }
  pending.set(key, entry)
  cx.changed('')
}

export function take<T>(pending: Pending<T>, key: string) {
  const ask = pending.get(key)
  if (ask) {
    pending.delete(key)
    ask.cancel()
  }
  return ask
}
