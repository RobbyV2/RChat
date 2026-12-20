import { verifyBridgeProof, type BridgeProofOptions } from '../identity/binding'
import { isKeyId } from './keys'

// The instance's widget bridge as a member device knows it. A member shows as the bridge, and
// connections to it go through the instance, only for a `VerifiedBridge`: the instance's own
// signed statement, checked against the keys of the instance this device is on. A member merely
// named like a bridge shows as it named itself.

const made = Symbol('verified bridge')

export class VerifiedBridge {
  private constructor(
    _: typeof made,
    // The bridge's P2P identity and the peer id it is reached under.
    readonly ik: string,
    readonly peer: string,
    // The host of the instance that runs it.
    readonly host: string,
    // When the statement ends (ms).
    readonly until: number
  ) {}

  // The bridge a statement names, or null when the statement does not check out for this
  // device's instance.
  static async of(proof: string, opts: BridgeProofOptions): Promise<VerifiedBridge | null> {
    try {
      const claims = await verifyBridgeProof(proof, opts)
      if (!isKeyId(claims.ik) || !claims.peer) return null
      return new VerifiedBridge(made, claims.ik, claims.peer, opts.host, claims.exp * 1000)
    } catch {
      return null
    }
  }

  get label() {
    return bridgeLabel(this.host)
  }
}

export const bridgeLabel = (host: string) => `Widget bridge (${host})`

export const PUBLISH_WARNING =
  'The bridge is a device this site runs. It joins as a member and keeps a copy of what the server holds. The people who run this site can read that copy.'

export const NOT_PUBLISHED_TEXT = "This server isn't published here yet"

export const VISITORS_READ_LABEL = 'Anyone can read this server'
export const visitorsReadLine = (on: boolean, site: boolean) =>
  !site
    ? 'Public reading is turned off on this site.'
    : on
      ? 'People who are not members read the channels everyone can view, through this site.'
      : 'Only members read this server.'
export const visitorsMembersLine = (visible: boolean) =>
  `${visible ? 'Visitors see how many members this server has.' : 'Visitors see no member count.'} People you invite can still see who is here.`

// What the mark on a bridge's member row says.
export const BRIDGE_TAG = 'Widget bridge'
