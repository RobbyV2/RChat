import { expect, test } from 'bun:test'
import type { Contact } from '../p2p/contacts'
import { dmRoomId } from '../p2p/dm'
import { keyId, newKeyPair } from '../p2p/keys'
import { conversation } from '../place/conversation'
import { featureAt, isUnsupported } from '../place/feature'
import { P2pDm } from '../place/place'
import { placeContract, type ContractWorld } from './helpers/place_contract'

const contact = (ik: string, state: Contact['state']): Contact => ({
  ik,
  name: 'Bob',
  petname: null,
  profile: null,
  certs: [],
  revocations: [],
  state,
  ignored: false,
  intros: [],
  verified: false,
  verifiedAt: null,
  warning: null,
  notice: null,
  host: 'x',
  added: 0,
  lastSeen: null,
})

// Ann's conversation with Bob: on P2P, a contact with two unread messages in their DM room.
const seat = (
  world: ContractWorld,
  state: Contact['state'] = 'mutual',
  calls: unknown[][] = []
) => {
  const { place, app } = world.ann
  if (!app) return featureAt(conversation, place)
  const me = keyId(newKeyPair().pk)
  const bob = keyId(newKeyPair().pk)
  const room = dmRoomId(me, bob)
  app.useP2p.setState({
    me,
    contacts: [contact(bob, state)],
    rooms: { [room]: { id: room, peer: bob, seq: 1, unread: 2, pings: 1, lastTs: 0 } },
  } as never)
  Object.assign(app.p2pDm, { openDm: (ik: string) => void calls.push(['dm', ik === bob]) })
  Object.assign(app.p2p, {
    openDialog: (d: { kind: string }) => void calls.push(['card', d.kind]),
  })
  return featureAt(conversation, place.kind === 'p2pDm' ? P2pDm.open(app, room) : place)
}

placeContract(conversation, (kind, world) => {
  const dm = kind === 'hostedDm' || kind === 'p2pDm'

  test('only a DM is a conversation', () => {
    expect(isUnsupported(seat(world()))).toBe(!dm)
  })

  if (!dm) return

  test('the row names the other side and keeps its state while nothing changes', () => {
    const here = seat(world())
    if (isUnsupported(here)) throw new Error(here.line)
    const state = here.state.get()
    expect(here.state.get()).toBe(state)
    expect(state.ready).toBe(true)
    expect(state.face.kind === 'account' ? state.face.user.username : state.face.ik).toBe(
      kind === 'hostedDm' ? 'bob' : (state.contact?.ik ?? '')
    )
    expect(state.contact?.state ?? null).toBe(kind === 'p2pDm' ? 'mutual' : null)
    if (kind === 'p2pDm') expect([state.unread, state.pings]).toEqual([true, 1])
  })

  if (kind !== 'p2pDm') return

  test('opening a mutual contact opens the DM, anyone else shows their card', () => {
    const calls: unknown[][] = []
    const mutual = seat(world(), 'mutual', calls)
    if (isUnsupported(mutual)) throw new Error(mutual.line)
    mutual.open('home')
    const pending = seat(world(), 'outgoing', calls)
    if (isUnsupported(pending)) throw new Error(pending.line)
    expect(pending.state.get().unread).toBe(false)
    pending.open('home')
    expect(calls).toEqual([
      ['dm', true],
      ['card', 'contact'],
    ])
  })
})
