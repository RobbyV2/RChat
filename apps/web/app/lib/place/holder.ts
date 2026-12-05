import type { AccountSession } from '../client/session'
import type { P2pApp } from '../p2p/app/runtime'
import { isUnsupported, type Unsupported } from './feature'
import { derived, type Live } from './live'

// Who holds places: an account on an instance (its servers and DMs), or a P2P identity (its
// rooms and conversations). What spans a holder's places (what is unread in them, its
// conversation list) is written against these two handles, as a place's feature is written
// against the four places.
export type HolderKind = 'hostedAccount' | 'p2pIdentity'

const made = new WeakMap<object, Holder>()

const held = <H extends Holder>(owner: object, make: () => H): H => {
  const known = made.get(owner)
  if (known) return known as H
  const fresh = make()
  made.set(owner, fresh)
  return fresh
}

export class HostedAccount {
  readonly kind = 'hostedAccount' as const
  private constructor(readonly account: AccountSession) {}
  static of(account: AccountSession) {
    return held(account, () => new HostedAccount(account))
  }
}

export class P2pIdentity {
  readonly kind = 'p2pIdentity' as const
  readonly account: AccountSession
  private constructor(readonly app: P2pApp) {
    this.account = app.owner
  }
  static of(app: P2pApp) {
    return held(app, () => new P2pIdentity(app))
  }
}

export type Holder = HostedAccount | P2pIdentity

// The two sides of a holder's feature. Both keys are required: a feature that leaves a side out
// does not compile, and a side that cannot have it says so with a line.
export interface HolderSides<F> {
  hostedAccount: (holder: HostedAccount) => F | Unsupported
  p2pIdentity: (holder: P2pIdentity) => F | Unsupported
}

const sides = new WeakMap<object, HolderSides<unknown>>()
const built = new WeakMap<Holder, Map<object, unknown>>()

export class HolderFeature<F> {
  // Keeps features of different surfaces apart for the type checker.
  declare private readonly surface: F
  private constructor(readonly name: string) {}
  static define<F>(name: string, impl: HolderSides<F>): HolderFeature<F> {
    const feature = new HolderFeature<F>(name)
    sides.set(feature, impl)
    return feature
  }
}

export const defineHolderFeature = <F>(name: string, impl: HolderSides<F>): HolderFeature<F> =>
  HolderFeature.define(name, impl)

// The feature as `holder` has it, built once per holder.
export function featureOf<F>(feature: HolderFeature<F>, holder: Holder): F | Unsupported {
  let known = built.get(holder)
  if (!known) {
    known = new Map()
    built.set(holder, known)
  }
  if (known.has(feature)) return known.get(feature) as F | Unsupported
  const impl = sides.get(feature) as HolderSides<F>
  const fresh =
    holder.kind === 'hostedAccount' ? impl.hostedAccount(holder) : impl.p2pIdentity(holder)
  known.set(feature, fresh)
  return fresh
}

// One source per holder. Switching the foreground identity keeps the existing snapshot.
export function holderSources<F>(account: AccountSession, feature: HolderFeature<F>): Live<F[]> {
  const { list: get, subscribe } = account.identities
  return derived({ get, subscribe }, apps =>
    [HostedAccount.of(account), ...apps.map(app => P2pIdentity.of(app))].flatMap(holder => {
      const value = featureOf(feature, holder)
      return isUnsupported(value) ? [] : [value]
    })
  )
}
