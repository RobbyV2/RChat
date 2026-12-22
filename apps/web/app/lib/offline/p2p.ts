/**
 * Small, transport-agnostic helpers for downloading P2P history.
 *
 * The P2P protocol owns the wire format and the local DAG. This module only
 * coordinates a history walk so callers can use the same rules from the web
 * app, a worker, or an import/export job. A peer that does not advertise the
 * bulk capability is still usable through the normal pull path.
 */

export const P2P_BULK_CAPABILITY = 'bulk1'
export const P2P_PULL_CREDITS = 4
export const P2P_BULK_PER_PEER = 1
export const P2P_MESSAGE_MAX = 1024 * 1024

const encoder = new TextEncoder()
export const utf8Size = (value: unknown) => encoder.encode(JSON.stringify(value)).length

export interface P2pHistoryEvent {
  id: string
  sender: string
  createdAt: number
  channel?: string | null
  prev?: readonly string[]
}

export interface P2pHistoryPage<E extends P2pHistoryEvent = P2pHistoryEvent> {
  events: readonly E[]
  /** True when the peer may have another older page. */
  more: boolean
}

export interface P2pHistoryRequest {
  room: string
  channel?: string
  from: readonly string[]
  have: ReadonlySet<string>
  limit: number
  /** Set only when the peer advertised `bulk1`. */
  bulk: boolean
}

export interface P2pHistoryPeer<E extends P2pHistoryEvent = P2pHistoryEvent> {
  id: string
  capabilities?: readonly string[]
  pull(request: P2pHistoryRequest): Promise<P2pHistoryPage<E>>
}

export interface P2pHistoryProgress {
  received: number
  peers: number
  partial: boolean
  skipped: number
  done: boolean
}

export interface P2pHistoryOptions<E extends P2pHistoryEvent = P2pHistoryEvent> {
  room: string
  channel?: { id: string; createdAt: number }
  peers: readonly P2pHistoryPeer<E>[]
  /** Current heads, newest first. */
  heads: readonly string[]
  /** Already stored event ids. */
  have?: Iterable<string>
  /** A sender over its kept share. Such a branch is not followed. */
  overShare?: (sender: string) => boolean
  /** A larger value is useful for tests and for a deliberate manual download. */
  pageSize?: number
  /** Stop after this many pages even when a peer keeps reporting `more`. */
  maxPages?: number
  onProgress?: (progress: P2pHistoryProgress) => void
}

export interface P2pHistoryResult<E extends P2pHistoryEvent = P2pHistoryEvent> {
  events: E[]
  partial: boolean
  /** Number of events omitted because their branch exceeded the sender share. */
  skipped: number
  pages: number
}

const unique = <T>(items: Iterable<T>) => [...new Set(items)]

export const supportsBulk = (peer: Pick<P2pHistoryPeer, 'capabilities'>) =>
  peer.capabilities?.includes(P2P_BULK_CAPABILITY) === true

/**
 * Compute the next walk frontier. When all events in a branch belong to an
 * over-share sender, the branch is intentionally dropped. This bounds a
 * backdated flood without changing the normal DAG walk.
 */
export function nextFrontier<E extends P2pHistoryEvent>(
  events: readonly E[],
  overShare: (sender: string) => boolean = () => false
) {
  const currentIds = new Set(events.map(event => event.id))
  const frontier: string[] = []
  let skipped = 0
  for (const event of events) {
    const parents = (event.prev ?? []).filter(parent => !currentIds.has(parent))
    if (!parents.length) continue
    if (overShare(event.sender)) {
      skipped += parents.length
      continue
    }
    frontier.push(...parents)
  }
  // Leave filtering against `have` to the caller. A page can contain only one side
  // of a merge, so every parent outside this page remains a valid next frontier.
  return { frontier: unique(frontier), skipped }
}

const channelDone = <E extends P2pHistoryEvent>(
  event: E,
  channel?: P2pHistoryOptions<E>['channel']
) => channel !== undefined && event.channel === channel.id && event.createdAt < channel.createdAt

/**
 * Walk older history from the currently available heads. Four pulls may be in
 * flight at once and only one bulk pull is allowed for a given peer. Older
 * peers are queried with a normal pull, preserving backwards compatibility.
 */
export async function downloadP2pHistory<E extends P2pHistoryEvent>(
  options: P2pHistoryOptions<E>
): Promise<P2pHistoryResult<E>> {
  const have = new Set(options.have ?? [])
  const events: E[] = []
  let frontier = unique(options.heads)
  let partial = false
  let skipped = 0
  let pages = 0
  let cursor = 0
  const tried = new Set<number>()
  const pageSize = Math.max(1, Math.min(2000, Math.floor(options.pageSize ?? 2000)))
  const maxPages = Math.max(1, Math.floor(options.maxPages ?? Number.MAX_SAFE_INTEGER))
  const progress = (done: boolean) =>
    options.onProgress?.({
      received: events.length,
      peers: options.peers.length,
      partial,
      skipped,
      done,
    })

  progress(false)
  while (frontier.length && pages < maxPages && options.peers.length) {
    const batch: P2pHistoryPeer<E>[] = []
    const indexes: number[] = []
    for (
      let offset = 0;
      offset < options.peers.length && batch.length < P2P_PULL_CREDITS;
      offset++
    ) {
      const index = (cursor + offset) % options.peers.length
      if (tried.has(index)) continue
      tried.add(index)
      indexes.push(index)
      batch.push(options.peers[index])
    }
    if (!batch.length) break
    cursor = (indexes.at(-1)! + 1) % options.peers.length
    const requested = frontier
    const results = await Promise.all(
      batch.map(async peer => {
        const bulk = supportsBulk(peer)
        return peer.pull({
          room: options.room,
          channel: options.channel?.id,
          from: requested,
          have,
          limit: pageSize,
          bulk,
        })
      })
    )
    pages += results.length
    const incoming: E[] = []
    for (const page of results) {
      for (const event of page.events) {
        if (have.has(event.id)) continue
        if (options.channel && event.channel !== options.channel.id) continue
        if (channelDone(event, options.channel)) continue
        have.add(event.id)
        incoming.push(event)
      }
      if (page.more) partial = true
    }
    if (!incoming.length) {
      // A peer can be online while holding no older history. Retain the
      // partial marker only when at least one peer explicitly had more.
      if (tried.size >= options.peers.length) break
      continue
    }
    events.push(...incoming)
    tried.clear()
    const next = nextFrontier(incoming, options.overShare)
    skipped += next.skipped
    frontier = next.frontier.filter(id => !have.has(id))
    // Once every branch is older than a channel's creation point the channel
    // walk is complete, even when the containing room has older events.
    if (
      options.channel &&
      incoming.length > 0 &&
      incoming.every(event => channelDone(event, options.channel))
    )
      break
    progress(false)
  }
  if (frontier.length && pages >= maxPages) partial = true
  progress(true)
  return { events, partial, skipped, pages }
}

export const p2pHistory = downloadP2pHistory
