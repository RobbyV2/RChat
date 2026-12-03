import { expect, test } from 'bun:test'
import type { NameValue } from '../names'
import type { Contact } from '../p2p/contacts'
import { featureAt, isUnsupported } from '../place/feature'
import { placeRow, type PlaceRow } from '../place/place_row'
import type { Channel } from '../types'
import { placeContract, type ContractWorld } from './helpers/place_contract'
import { serverDetail } from './fixtures'
import { peerServerView } from './peer_fixture'

const contact = (ik: string) =>
  ({
    ik,
    name: 'Bob',
    petname: null,
    profile: null,
    certs: [],
    revocations: [],
    state: 'mutual',
    ignored: false,
    intros: [],
    verified: false,
    verifiedAt: null,
    added: 0,
  }) as unknown as Contact

// Ann's place with something unread in it: channel `general` of a server, or her conversation
// with Bob. `calls` collects what the row asks its side to do.
const seat = (world: ContractWorld, calls: unknown[][] = []) => {
  const { place, account, app } = world.ann
  const note =
    (what: string) =>
    (...args: unknown[]) =>
      void calls.push([what, ...args])
  if (app) {
    app.useP2p.setState({
      contacts: [contact('B')],
      rooms:
        place.kind === 'p2pDm'
          ? { [world.room]: { id: world.room, peer: 'B', seq: 1, unread: 2, pings: 1, lastTs: 0 } }
          : {},
      servers:
        place.kind === 'p2pRoom'
          ? {
              [world.room]: peerServerView(world.room, 'A', {
                name: 'Harbor',
                channels: [{ id: 'general', name: 'general', kind: 'text' }],
                chans: { general: { unread: 2, pings: 1, readSeq: 0 } },
              } as never),
            }
          : {},
    } as never)
    Object.assign(app.p2pServer, { open: note('open'), markAllRead: note('readAll') })
    Object.assign(app.p2pDm, { openDm: note('openDm'), markRead: note('read') })
    Object.assign(app.p2p, { openHome: note('home') })
  } else {
    account.store.setState({
      servers: {
        [world.server]: serverDetail(world.server, {
          display_name: 'Harbor',
          channels: [{ id: 1, name: 'general', kind: 'text' } as Channel],
        }),
      },
      reads: {
        c1: { lastRead: 1, latest: 2, server: world.server },
        [`d${world.dmId}`]: { lastRead: 1, latest: 2 },
      },
      pings: {
        c1: { scope: 'c1', server: world.server, bulk: 1, bulkUntil: 0, ids: [] },
        [`d${world.dmId}`]: { scope: `d${world.dmId}`, bulk: 1, bulkUntil: 0, ids: [] },
      },
      openServer: async (...args: unknown[]) => note('openServer')(...args),
      openDm: async (...args: unknown[]) => note('openDm')(...args),
      markScopesRead: async (...args: unknown[]) => note('read')(...args),
      markServerRead: async (...args: unknown[]) => note('readAll')(...args),
    } as never)
  }
  const here = featureAt(placeRow, place)
  if (isUnsupported(here)) throw new Error(here.line)
  return here
}

const channelOf = (world: ContractWorld) =>
  world.kind === 'hostedServer' ? '1' : world.kind === 'p2pRoom' ? 'general' : null

const text = (name: NameValue | string) =>
  typeof name === 'string' ? name : name.kind === 'person' ? name.display : name.text

const shown = (rows: PlaceRow, channel: string | null) => {
  const { label, where } = rows.row(channel).get()
  return { label: label.kind === 'name' ? text(label.of) : label.text, where: text(where) }
}

placeContract(placeRow, (kind, world) => {
  const server = kind === 'hostedServer' || kind === 'p2pRoom'

  test('a row says what it is and what is unread there, and keeps its value', () => {
    const rows = seat(world())
    const channel = channelOf(world())
    const row = rows.row(channel).get()
    expect(rows.row(channel).get()).toBe(row)
    expect(typeof rows.row(channel).initial?.().unread).toBe('boolean')
    expect([row.unread, row.pings]).toEqual([true, 1])
    expect(row.face.kind).toBe(server ? 'channel' : kind === 'hostedDm' ? 'account' : 'key')
    expect(row.peer).toBe(kind === 'p2pRoom')
    expect(shown(rows, channel)).toEqual(
      server
        ? { label: 'general', where: 'Harbor' }
        : kind === 'hostedDm'
          ? { label: 'bob', where: 'Direct message' }
          : { label: 'Bob', where: 'P2P direct message' }
    )
    expect(rows.read(channel).length).toBe(1)
  })

  test('the names last seen stand in until the place is known', () => {
    if (kind !== 'hostedServer') return
    const rows = seat(world())
    world().ann.account.store.setState({ servers: {} })
    const row = rows.row('1', { channel: 'general', server: 'Harbor' }).get()
    expect(row.label).toEqual({ kind: 'channel', text: 'general', own: false })
    expect(text(row.where)).toBe('Harbor')
  })

  test('opening it and marking it read reach its side', () => {
    const calls: unknown[][] = []
    const rows = seat(world(), calls)
    const channel = channelOf(world())
    rows.open(channel)
    rows.markRead(channel)
    expect(calls).toEqual(
      kind === 'hostedServer'
        ? [
            ['openServer', world().server, 1],
            ['read', ['c1']],
          ]
        : kind === 'hostedDm'
          ? [
              ['openDm', world().dmId],
              ['read', [`d${world().dmId}`]],
            ]
          : kind === 'p2pRoom'
            ? [
                ['open', world().room, 'general'],
                ['read', `${world().room}/general`],
              ]
            : [['home'], ['openDm', 'B'], ['read', world().room]]
    )
  })

  if (!server) return

  test('a server has a row of its own, with all that is unread in it', () => {
    const calls: unknown[][] = []
    const rows = seat(world(), calls)
    const row = rows.row(null).get()
    expect(row.face.kind).toBe(kind === 'hostedServer' ? 'server' : 'room')
    expect([row.unread, row.pings, row.peer]).toEqual([true, 1, kind === 'p2pRoom'])
    expect(shown(rows, null).label).toBe('Harbor')
    rows.open(null)
    rows.markRead(null)
    expect(calls.map(c => c[0])).toEqual(
      kind === 'hostedServer' ? ['openServer', 'readAll'] : ['open', 'readAll']
    )
  })
})
