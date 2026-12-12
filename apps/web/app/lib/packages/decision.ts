import { randomHex } from '../bytes'

export interface HostChoice {
  readonly id: string
  readonly signal: AbortSignal
  accept(checked: readonly string[]): boolean
  cancel(): void
}

// The protected host holds both answers. Closing the surface settles any outstanding
// question first, so neither an old button nor a delayed reply can authorize a new one.
export function askHost<Details extends object>(
  present: (question: Details & HostChoice) => void,
  details: Details,
  stop: AbortSignal,
  required: ReadonlySet<string> = new Set()
): Promise<boolean> {
  const life = new AbortController()
  return new Promise(resolve => {
    const finish = (ok: boolean) => {
      if (life.signal.aborted) return
      stop.removeEventListener('abort', cancel)
      life.abort()
      resolve(ok && !stop.aborted)
    }
    const cancel = () => finish(false)
    if (stop.aborted) return cancel()
    stop.addEventListener('abort', cancel, { once: true })
    try {
      present(
        Object.freeze({
          ...details,
          id: randomHex(16),
          signal: life.signal,
          cancel,
          accept(checked: readonly string[]) {
            if (life.signal.aborted || stop.aborted) return false
            for (const key of required) if (!checked.includes(key)) return false
            finish(true)
            return true
          },
        })
      )
    } catch {
      cancel()
    }
  })
}
