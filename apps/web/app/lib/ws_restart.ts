import { int, obj, tagged } from './schema'
import type { Cancel } from './clock'
import { time } from './platform/time'

// A gateway can move its own sockets. This message never reaches the account event router.
const notice = tagged('type', { reconnect: obj({ after_ms: int({ min: 0, max: 300_000 }) }) })

export class Restart {
  private pending: Cancel | null = null

  accept(raw: unknown, move: () => void): boolean {
    if (!raw || typeof raw !== 'object' || !('type' in raw) || raw.type !== 'reconnect')
      return false
    if (this.pending) return true
    const read = notice.parse(raw)
    if (read.ok) this.pending = time().after(read.value.after_ms, move)
    return true
  }

  clear() {
    this.pending?.()
    this.pending = null
  }
}
