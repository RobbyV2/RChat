import type { Summary } from '../acl/summary'
import type { RateWindow } from '../rate'
import type { Carried, Reapply } from '../acl_room'
import type { ServerInvites, ServerLinks, ServerQueue } from '../core_load'
import type { Reached } from '../flows'
import type { Migrated, Mod } from './types'

// Loading and receipt (load.ts, receive.ts). Also written by: the facade (`lock`), and the
// modules that post or redeem a join (codes.ts, storage.ts, transfer.ts: `joinPosted`).
export interface SyncRt {
  sum: Summary
  // Members whose summary changed since the cache was written ('all': write them all).
  sumDirty: Set<string> | 'all'
  lock: Promise<unknown>
  loading: Promise<void> | null
  joinPosted: boolean
  // Missing parents, future deliveries and bounded refusals are owned by the core.
  queue: ServerQueue
  invites: ServerInvites
  // Invites (add ids, by inviter) another member posted: a tick posts a mark, so the invitee's
  // join has the acknowledgement of a third member it needs (W3(e)), while the invite is
  // pending and its inviter a member; at most one per inviter per `server.vouchInviterMs` and one per room
  // per `server.vouchRoomMs`.
  vouch: Map<string, string>
  vouchedAt: number
  // Our own ACL events we must hold before we sign again.
  need: Set<string>
  // The content of the event the `about` register names for members (the whole card), once a
  // member's device holds it.
  card: Record<string, unknown> | null
  // Resolved from signed onboarding docs. Null means no docs, undefined means still unknown.
  roster?: { role: string | null } | null
}

// Storage passes, bodies wanted back, proofs and acknowledgements (storage.ts, the only writer;
// the others mark work due through it).
export interface StoreRt {
  // Storage passes (`server.storeMs`): due when the state or the held content changed.
  storeDirty: boolean
  storeAt: number
  // Content held without its body (purged, evicted, stripped by its author), and those of them
  // that show and are wanted back from peers.
  bodiless: Set<string>
  want: Set<string>
  wantAt: number
  // Bodies evicted for space that someone viewed: wanted back.
  viewed: Set<string>
  // Per sender, where the next eviction walk starts (dag.ts oldestBodies `from`).
  evictFrom: Map<string, string>
  // Proofs to post, by device: the fork point and when; the lowest one posted per device, and
  // when we posted the last ones.
  proofs: Map<string, { f: number; due: number }>
  proofed: Map<string, number>
  proofTimes: RateWindow
  // A mark acknowledging a moderator's redaction: when due, and the last one.
  ackDue: number | null
  ackAt: number
  joinWait: string | null
}

// Moderation waiting for sync, removals that reach invitees, and our denies to apply again
// (moderation.ts). Also written by: devices.ts (`reapply`, `conflict`) and load.ts (`reapply`).
export interface ModRt {
  // Moderation waiting for sync, and the heads each peer last sent and when.
  mods: Mod[]
  modsBusy: boolean
  reports: Map<string, { at: number; state: string[] }>
  reached: Reached[]
  reapply: Reapply[]
  conflict: boolean
}

// Following an upgrade and carrying a copy over (transfer.ts). Also written by: devices.ts
// (`upgrade`) and load.ts (`migrated`).
export interface XferRt {
  // The members a new copy's carry-over names, once all of it is here; the carry-over
  // as read (undefined: read it again), and whether it is done and compared.
  carriedMembers?: Set<string>
  migrated?: Migrated | null
  migrateRevision?: number
  migrateChecked?: boolean
  // Following an upgrade, and the new owner carrying the old copy over, in flight; the
  // new copy's `migrate` content and how its member list differs from the old copy's.
  following: boolean
  carrying: boolean
  migrateDiff: { added: string[]; removed: string[] } | null
  // Acknowledging a new owner's carry-over: when, and the ACL count then.
  carryAckAt: number
  carryAckCount: number | null
  // The old copy as an upgrade carries it, and whether the carry-over into this
  // copy said it is done.
  carried?: { up: string; s: Carried }
  carryDone: boolean
  carryAckLater?: unknown
  // Acknowledgements posted (kept in the room record too), how many the carry-over can need
  // (from the old copy), and the owners' ACL count and when it last grew here (or we started).
  carryAcks: number
  carryMax?: number
  carrySeen: number | null
  carryAt: number
  checkLater?: unknown
  // The upgrade of the old copy this one follows, and how often the carry-over found
  // the old copy not loaded yet.
  upgrade?: string
  carryTries?: number
  // `carryRoles` running, and asked for again meanwhile.
  givingRoles?: boolean
  giveAgain?: boolean
}

// The member lists the views read (the facade's "Rooms and members", the only writer) and who
// may be sent our content of which channel (pushes).
export interface ViewRt {
  routes?: {
    links: ServerLinks
    me: string
    members: Summary['members']
    old?: Summary['members']
    carried?: Set<string> | readonly string[]
    joining: boolean
    legacy: boolean
    cascade?: number | null
    others?: string[]
    candidates?: string[]
  }
  // Who may be sent our content of which channel (`ik\nch`), in the current state (pushes).
  views: Map<string, boolean>
}

// The runtime record of a server room on this device (never stored), by the module that owns
// each part: what it writes, the others read. A field written by more than one module sits with
// the one that keeps its invariant.
export interface RtParts extends SyncRt, StoreRt, ModRt, XferRt, ViewRt {}

// The record as every server module reads it: no field of it can be assigned. A part's owners
// write it through the part (`syncPart`, `storePart`, ...), whose imports eslint gives to
// those modules alone.
export type Rt = Readonly<RtParts>

export const syncPart = (rt: Rt): SyncRt => rt as RtParts
export const storePart = (rt: Rt): StoreRt => rt as RtParts
export const modPart = (rt: Rt): ModRt => rt as RtParts
export const xferPart = (rt: Rt): XferRt => rt as RtParts
export const viewPart = (rt: Rt): ViewRt => rt as RtParts
