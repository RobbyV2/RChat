import type { AccountSession } from './session'
import type { ConfirmRequest } from '../store_types'
import type { HostedDm, HostedServer, P2pDm, P2pRoom } from '../place/place'
import type { P2pApp } from '../p2p/app/runtime'
import type { Live } from '../place/live'

// Where a call or a voice channel is: a hosted server's voice, a hosted DM's call, a P2P
// room's voice, a P2P DM's call.
export type CallPlace = HostedServer | HostedDm | P2pRoom | P2pDm

export interface CallSource {
  place: CallPlace
  // A relay owns its own RTC manager while the call still belongs to this account.
  sharingScreen?: () => boolean
  // Federated voice rosters and deafen state also live outside the account store.
  remoteVoice?: {
    me: string
    view: Live<{
      status: string
      users: readonly string[]
      audio: { muted: boolean; deafened: boolean }
    }>
  }
}

export interface CallClaim extends CallSource {
  // The account the place belongs to.
  account: AccountSession
  release(): void
  current(): boolean
}

// The P2P identity a claim's place belongs to; undefined for a hosted place.
export const claimApp = (claim: CallClaim | null | undefined): P2pApp | undefined =>
  claim && (claim.place.kind === 'p2pRoom' || claim.place.kind === 'p2pDm')
    ? claim.place.app
    : undefined

// Claims the media for a call in P2P room `room` (a room or a DM's room).
export type ClaimMedia = (
  room: string,
  leave: () => void,
  valid: () => boolean
) => Promise<CallClaim | null>

export class CallGuard {
  private active: (CallClaim & { leave(): void }) | null = null
  private expanded: CallClaim | null = null
  expandedCall = () => this.expanded

  expand(call: CallClaim) {
    if (call !== this.active || this.expanded === call) return
    this.expanded = call
    this.publish()
  }

  collapse = () => {
    if (!this.expanded) return
    this.expanded = null
    this.publish()
  }

  private listeners = new Set<() => void>()
  private pending: { account: AccountSession; cancel(): void } | null = null

  current = (): CallClaim | null => this.active

  // Only the claim's own outgoing screen counts. The call can belong to a
  // different session from the one whose page is on screen.
  sharingScreen = () => {
    const call = this.active
    return (
      call !== null &&
      (call.sharingScreen?.() ?? (claimApp(call)?.callRtc ?? call.account.rtc).sharing)
    )
  }

  watchSharing = (changed: () => void) => {
    let sharing = this.sharingScreen()
    let owner: AccountSession | undefined
    let unwatch: (() => void) | undefined
    const notify = () => {
      const next = this.sharingScreen()
      if (sharing === next) return
      sharing = next
      changed()
    }
    const follow = () => {
      const account = this.active?.account
      if (account !== owner) {
        unwatch?.()
        owner = account
        unwatch = owner?.store.subscribe((now, before) => {
          if (now.rtcTick !== before.rtcTick) notify()
        })
      }
      notify()
    }
    const off = this.subscribe(follow)
    follow()
    return () => {
      off()
      unwatch?.()
    }
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener)
    return () => void this.listeners.delete(listener)
  }

  private publish() {
    for (const listener of this.listeners) listener()
  }

  end(account: AccountSession) {
    if (this.pending?.account === account) this.pending.cancel()
    const active = this.active
    if (active?.account === account) {
      active.release()
      active.leave()
    }
  }

  request(source: CallSource, leave: () => void, valid: () => boolean = () => true) {
    const previous = this.active
    this.pending?.cancel()
    const claim = (): CallClaim | null => {
      if (!valid() || (this.active && this.active !== previous)) return null
      if (previous && this.active === previous) {
        previous.release()
        previous.leave()
      }
      const next = {
        place: source.place,
        sharingScreen: source.sharingScreen,
        remoteVoice: source.remoteVoice,
        account: source.place.account,
        leave,
        current: () => this.active === next,
        release: () => {
          if (this.active !== next) return
          this.expanded = null
          this.active = null
          this.publish()
        },
      }
      this.active = next
      this.publish()
      return next
    }
    if (!previous) return Promise.resolve(claim())
    const { account } = source.place
    return new Promise<CallClaim | null>(resolve => {
      let settled = false
      const finish = (accepted: boolean) => {
        if (settled) return
        settled = true
        unsubscribe()
        this.pending = null
        if (account.store.getState().confirm === request) account.store.getState().closeConfirm()
        resolve(accepted ? claim() : null)
      }
      const request: ConfirmRequest = {
        title: 'Switch call?',
        bodyName: previous.account.id,
        body: `This ends your call as ${previous.account.id}.`,
        confirm: 'Switch',
        action: () => finish(true),
      }
      const unsubscribe = account.store.subscribe((now, before) => {
        if (now.confirm === request && !valid()) finish(false)
        else if (before.confirm === request && now.confirm !== request)
          queueMicrotask(() => finish(false))
      })
      this.pending = { account, cancel: () => finish(false) }
      account.store.getState().askConfirm(request)
    })
  }
}
