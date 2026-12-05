import type { EvalLimits } from './acl/rules'
import { HostBase, WorkerHost, type Body, type HostRequest, type WorkerLike } from './resolve_host'

// The evaluator of P2P servers in up to `size` workers, started as rooms first ask. A room stays
// on the worker it was given, the live one with the fewest rooms, so a long join or re-run in
// one server doesn't hold up a server on another worker. A worker that fails moves only its
// rooms into this thread, and the owner loads them again (`onLost`); later rooms go to a new
// worker, up to twice `size` made in all.
export class WorkerPool extends HostBase {
  private hosts: WorkerHost[] = []
  private of = new Map<string, WorkerHost>()
  onLost: ((rooms: string[]) => void) | null = null

  constructor(
    private make: () => WorkerLike,
    private size: number,
    private limits?: EvalLimits
  ) {
    super()
  }

  private hostOf(room: string): WorkerHost {
    const had = this.of.get(room)
    if (had) return had
    const size = Math.max(1, this.size)
    const live = this.hosts.filter(h => h.live)
    let h: WorkerHost
    if (live.length < size && this.hosts.length < 2 * size) {
      const made = new WorkerHost(this.make, this.limits)
      made.onLost = () => this.lost(made)
      this.hosts.push(made)
      h = made
    } else {
      const load = new Map<WorkerHost, number>()
      for (const x of this.of.values()) load.set(x, (load.get(x) ?? 0) + 1)
      const pick = live.length ? live : this.hosts
      h = pick.reduce((a, b) => ((load.get(b) ?? 0) < (load.get(a) ?? 0) ? b : a))
    }
    this.of.set(room, h)
    return h
  }

  private lost(h: WorkerHost) {
    const rooms = [...this.of].filter(([, x]) => x === h).map(([room]) => room)
    this.onLost?.(rooms)
  }

  protected dispatch<T>(m: Body<HostRequest>): Promise<T> {
    return this.hostOf((m as { room: string }).room).request<T>(m)
  }

  // The rooms each worker serves (tests).
  rooms(): string[][] {
    return this.hosts.map(h => [...this.of].filter(([, x]) => x === h).map(([room]) => room))
  }

  drop(room: string) {
    this.of.get(room)?.drop(room)
    this.of.delete(room)
  }

  stop() {
    for (const h of this.hosts) h.stop()
  }
}
