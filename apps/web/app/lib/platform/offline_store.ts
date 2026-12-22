import type { Message } from '../api/gen'
import type { Part, Scope, Snapshot, Update } from '../offline/copy_layout'
import type { Retention } from '../offline/retention'

export interface OfflineOwner {
  origin: string
  instance: string
  username: string
  shared: false
  device?: string
  signal: AbortSignal
}

export type WindowAnchor =
  { before: number } | { after: number } | { around: number } | { latest: true }

export interface StoredScope extends Omit<Snapshot, 'rows'> {
  server: string | null
  label?: string
  sensitive?: boolean
  oldestAt?: number
  ver: number
  held: number
  top: number
  bytes: number
  lastOpened: number
  newestAt: number
}

export interface OfflineWindow {
  rows: Message[]
  earlier: boolean
  later: boolean
  gaps: [number, number][]
}

export type SavedText = Pick<StoredScope, 'scope' | 'server' | 'label' | 'sensitive'> & {
  rows: Message[]
}

export interface OfflineStore {
  revision(scope: Scope): Promise<number>
  scope(scope: Scope): Promise<StoredScope | null>
  all(scope: Scope): Promise<Message[]>
  list(after?: Scope): Promise<StoredScope[]>
  window(scope: Scope, part: Part, anchor: WindowAnchor, limit?: number): Promise<OfflineWindow>
  // Network responses carry the scope version observed at request time. A stale response
  // must be fetched again. Local changes replay over a fresh snapshot on conflict.
  apply(scope: Scope, server: string | null, update: Change): Promise<StoredScope | null>
  // A restore replaces only automatic text. The old copy survives any failed validation or write.
  replace(
    copies: SavedText[],
    opened: number,
    retention: Retention,
    check: () => void
  ): Promise<void>
  trim(policy: Retention, now: number, deviceRoom: number): Promise<void>
  remove(scope: Scope): Promise<void>
  clear(): Promise<void>
  close(): void
}

export const SCOPE_PAGE_SIZE = 50

export async function* allScopes(list: OfflineStore['list']) {
  let after: Scope | undefined
  for (;;) {
    const rows = await list(after)
    yield* rows
    if (rows.length < SCOPE_PAGE_SIZE) return
    after = rows.at(-1)?.scope
  }
}

export type Change =
  | {
      event: Extract<Update, { kind: 'page' | 'changes' | 'viewed' | 'withdraw' }>
      version: number
      opened: number
      label?: string
      sensitive?: boolean
      retention?: Retention
    }
  | { event: Extract<Update, { kind: 'live' | 'denied' | 'gone' | 'trim' }> }
