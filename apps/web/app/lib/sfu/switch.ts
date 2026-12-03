// Which way a call's media goes: peer to peer between everyone (mesh), once through the
// instance's media server (sfu), or both, when some participants can't use the server (hybrid).

export type Transport = 'mesh' | 'sfu' | 'hybrid'

// What a call is about to choose from. The input is a tagged-union friendly record: new inputs
// are optional fields, so older callers keep their meaning.
export interface TransportInput {
  // People in the call, this device included.
  count: number
  // The media server is used above this many people.
  at: number
  // The instance offers its media server.
  sfu: boolean
  // For each other participant: whether it can take its media from the server.
  peersOk: boolean[]
  // Whether the call's frames must be sealed end to end before they leave the device.
  e2ee: 'none' | 'required'
  // Whether this device can seal frames (encoded transforms).
  e2eeOk: boolean
}

export const transportFor = (x: TransportInput): Transport => {
  if (!x.sfu || x.count <= x.at) return 'mesh'
  if (x.e2ee === 'required' && !x.e2eeOk) return 'mesh'
  if (!x.peersOk.some(Boolean)) return 'mesh'
  return x.peersOk.every(Boolean) ? 'sfu' : 'hybrid'
}

// After its first move, a call moves only once what it wants held this long.
export const HOLD_MS = 10_000
// After the media server failed a call, the call doesn't try it again for this long.
export const RETRY_MS = 60_000

// Keeps a call from flapping between the mesh and the media server: after the first move, a move
// waits until what the call wants held for HOLD_MS, and the server isn't tried for RETRY_MS after
// it failed.
export class TransportHold {
  private moved = false
  private wanted = false
  private since = -Infinity
  private failedAt = -Infinity
  using: boolean = false

  private note(want: boolean, now: number) {
    if (want === this.wanted) return
    this.wanted = want
    this.since = now
  }

  private dueAt(want: boolean, now: number): number {
    const held = this.moved ? this.since + HOLD_MS : now
    return Math.max(held, want ? this.failedAt + RETRY_MS : -Infinity)
  }

  // Whether the call uses the server now, given that it should (`want`) at `now`.
  decide(want: boolean, now: number): boolean {
    this.note(want, now)
    if (want === this.using || this.dueAt(want, now) > now) return this.using
    this.using = want
    this.moved = true
    return want
  }

  // When the held move can happen, or null when none waits.
  wakeAt(want: boolean, now: number): number | null {
    this.note(want, now)
    if (want === this.using) return null
    const at = this.dueAt(want, now)
    return at > now ? at : null
  }

  // The server failed: the call is on the mesh at once.
  failed(now: number) {
    this.using = false
    this.moved = true
    this.failedAt = now
  }

  reset() {
    this.using = false
    this.moved = false
    this.wanted = false
    this.since = -Infinity
    this.failedAt = -Infinity
  }
}
