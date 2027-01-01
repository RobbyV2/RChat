import { expect, test } from 'bun:test'
import type { Contact } from '../p2p/contacts'
import { dmRoomId } from '../p2p/dm'
import { keyId, newKeyPair } from '../p2p/keys'
import { conversation } from '../place/conversation'
import { featureAt, isUnsupported } from '../place/feature'
import { HostedDm, P2pDm } from '../place/place'
import { placeContract, type ContractWorld } from './helpers/place_contract'

const counted = <T,>(items: T[]) => {
  let visits = 0
  const list = new Proxy(items, {
    get(target, key, receiver) {
      if (typeof key === 'string' && /^\d+$/.test(key)) visits++
      return Reflect.get(target, key, receiver)
    },
  })
  return { list, visits: () => visits }
}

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

  if (kind === 'hostedDm') {
    test('conversation rows share a lookup and update only for their own marks', () => {
      const { account } = world().ann
      const { store } = account
      const [dm] = store.getState().dms
      const { list: dms, visits } = counted(Array.from({ length: 50 }, (_, id) => ({ ...dm, id })))
      store.setState({ dms })
      const rows = dms.map((_, id) => {
        const row = featureAt(conversation, HostedDm.open(account, id))
        if (isUnsupported(row)) throw new Error(row.line)
        return row.state
      })
      const start = visits()
      const first = rows.map(row => row.get())
      store.setState({ reads: { d1: { lastRead: 0, latest: 2 } } })
      const next = rows.map(row => row.get())
      expect(visits() - start).toBe(dms.length)
      expect(next[1].unread).toBe(true)
      expect(next[2]).toBe(first[2])
      store.setState({ dms: dms.slice(2) })
      expect(rows[1].get().ready).toBe(false)
    })
    return
  }

  test('conversation rows share room lookups until the contacts or identity change', () => {
    const app = world().ann.app!
    const me = keyId(newKeyPair().pk)
    const { list: contacts, visits } = counted(
      Array.from({ length: 50 }, () => contact(keyId(newKeyPair().pk), 'mutual'))
    )
    const rows = contacts.map(c => {
      const row = featureAt(conversation, P2pDm.open(app, dmRoomId(me, c.ik)))
      if (isUnsupported(row)) throw new Error(row.line)
      return row.state
    })
    app.useP2p.setState({ me, contacts })
    const start = visits()
    expect(rows[0].get().ready).toBe(true)
    expect(visits() - start).toBe(1)
    const first = rows.map(row => row.get())
    app.useP2p.setState({ typing: {} })
    for (const [i, row] of rows.entries()) expect(row.get()).toBe(first[i])
    expect(visits() - start).toBe(contacts.length)
    app.useP2p.setState({ me: keyId(newKeyPair().pk) })
    expect(rows[0].get().ready).toBe(false)
    app.useP2p.setState({ me })
    expect(rows[0].get().ready).toBe(true)
    app.useP2p.setState({ contacts: contacts.slice(1) })
    expect(rows[0].get().ready).toBe(false)
    expect(rows[1].get().ready).toBe(true)
  })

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
