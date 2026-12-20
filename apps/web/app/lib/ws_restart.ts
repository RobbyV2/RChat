import { int, obj, tagged } from './schema'
import { sharedRules } from './perms'
import type { Cancel } from './clock'
import { time } from './platform/time'

// A gateway can move its own sockets. This message never reaches the account event router.
const notice = tagged('type', { reconnect: obj({ after_ms: int({ min: 0, max: 0xffff_ffff }) }) })

export class Restart {
  private pending: Cancel | null = null

  accept(raw: unknown, move: () => void): boolean {
    if (!raw || typeof raw !== 'object' || !('type' in raw) || raw.type !== 'reconnect')
      return false
    if (this.pending) return true
    const read = notice.parse(raw)
    if (read.ok) {
      const delay = sharedRules().restart_delay(read.value.after_ms)
      if (delay !== undefined) this.pending = time().after(delay, move)
    }
    return true
  }

  clear() {
    this.pending?.()
    this.pending = null
  }
}
