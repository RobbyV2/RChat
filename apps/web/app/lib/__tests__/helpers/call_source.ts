import type { CallSource } from '../../client/calls'
import type { AccountSession } from '../../client/session'
import type { P2pApp } from '../../p2p/app/runtime'
import { HostedDm, HostedServer, P2pDm, P2pRoom } from '../../place/place'

// What a call of `kind` claims for `account`: the voice channel or call its store (or its
// identity's store) holds now or starts with, else a stand-in place. A P2P place belongs to the account's own
// identity of that id where it has one, else to a stand-in that carries only the id.
export const callSource = (
  account: AccountSession,
  kind: 'voice' | 'dm' | 'p2p-call' | 'p2p-voice',
  identity = 'main'
): CallSource => {
  const s = account.store.getState()
  const first = account.store.getInitialState()
  const voice = s.voice ?? first.voice
  const call = s.call ?? first.call
  if (kind === 'voice') return { place: HostedServer.open(account, voice?.server ?? 'den') }
  if (kind === 'dm') return { place: HostedDm.open(account, call?.dmId ?? 1) }
  const held = account.identities.get(identity)
  const app = held ?? ({ localId: identity, owner: account } as P2pApp)
  const p = held?.useP2p.getState()
  return {
    place:
      kind === 'p2p-voice'
        ? P2pRoom.open(app, p?.voice?.room ?? 'room')
        : P2pDm.open(app, p?.call?.room ?? 'room'),
  }
}

// The identity id of a claim's place; undefined for a hosted place.
export const identityOf = (source: CallSource | null | undefined) =>
  source && (source.place.kind === 'p2pRoom' || source.place.kind === 'p2pDm')
    ? source.place.app.localId
    : undefined
