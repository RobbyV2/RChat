import type { CallSource } from '../../client/calls'
import type { AccountSession } from '../../client/session'
import type { P2pApp } from '../../p2p/app/runtime'
import { HostedDm, HostedServer, P2pDm, P2pRoom } from '../../place/place'

// What a call of `kind` claims for `account`: a hosted server's voice, a hosted DM's call, or a
// P2P room's voice and a P2P DM's call of `identity` (the account's own identity of that id where
// it has one, else a stand-in that carries only the id).
export const callSource = (
  account: AccountSession,
  kind: 'voice' | 'dm' | 'p2p-call' | 'p2p-voice',
  identity = 'main'
): CallSource => {
  if (kind === 'voice') return { place: HostedServer.open(account, 'den') }
  if (kind === 'dm') return { place: HostedDm.open(account, 1) }
  const app = account.identities.get(identity) ?? ({ localId: identity, owner: account } as P2pApp)
  return { place: kind === 'p2p-voice' ? P2pRoom.open(app, 'room') : P2pDm.open(app, 'room') }
}

// The identity id of a claim's place; undefined for a hosted place.
export const identityOf = (source: CallSource | null | undefined) =>
  source && (source.place.kind === 'p2pRoom' || source.place.kind === 'p2pDm')
    ? source.place.app.localId
    : undefined
