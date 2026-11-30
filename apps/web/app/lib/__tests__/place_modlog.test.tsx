import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LogRow } from '../../components/moderation_log'
import { NO_FILTERS } from '../audit'
import type { LogEvent } from '../audit_format'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import type { ServerView } from '../p2p/server'
import { P } from '../p2p/state'
import { featureAt, isUnsupported } from '../place/feature'
import { modlog, type LogEntry } from '../place/modlog'
import type { AuditEntry } from '../types'
import { serverDetail, user } from './fixtures'
import { placeContract, type ContractWorld } from './helpers/place_contract'

const kick: AuditEntry = {
  id: 1,
  action: 'member.kick',
  actor: user('ann', { display_name: 'Ann' }),
  staff: false,
  target: {
    kind: 'user',
    id: null,
    name: 'bob',
    user: user('bob', { display_name: 'Bob' }),
    staff: false,
    deleted: false,
  },
  details: { reason: 'spam' },
  hidden: false,
  created_at: 1_700_000_000,
}

const kickEvent: LogEvent = {
  id: 'e1',
  t: 'kick',
  a: 'A',
  at: 1_700_000_000_000,
  c: { to: 'B', reason: 'spam' },
  aseq: 1,
}

// Ann's side of a server or room she runs, with one kick of Bob in its log, and the queries asked.
const seat = (world: ContractWorld, asked: unknown[]) => {
  const { place, account } = world.ann
  if (place.kind === 'hostedServer') {
    account.store.setState({ servers: { [world.server]: serverDetail(world.server) } } as never)
    Object.assign(account.api, {
      listAudit: async (_s: string, cursor: string | null, query: Record<string, string>) => {
        asked.push(query)
        return { items: cursor === null ? [kick] : [], next: null }
      },
    })
  } else if (place.kind === 'p2pRoom') {
    const view = {
      id: world.room,
      name: 'Harbor',
      me: 'join',
      perms: P.Kick,
      rules: 5,
      seq: 1,
      owners: ['A'],
      roles: [],
      channels: [],
      categories: [],
      members: [
        { ik: 'A', name: 'Ann', m: 'join', roles: [] },
        { ik: 'B', name: 'Bob', m: 'left', roles: [] },
      ],
    } as unknown as ServerView
    const state = { servers: { [world.room]: view }, me: 'A' }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state)
    Object.assign(place.app.p2pServer, {
      moderationLog: async () => ({ events: [kickEvent], next: null, roleNames: {} }),
    })
  }
  return featureAt(modlog, place)
}

const flush = async () => {
  for (let i = 0; i < 40; i++) await new Promise(r => setTimeout(r, 5))
}

placeContract(modlog, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no log', () => {
      const here = seat(world(), [])
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const hosted = kind === 'hostedServer'

  test('reading the log settings twice returns the same snapshot', () => {
    const log = seat(world(), [])
    if (isUnsupported(log)) throw new Error(log.line)
    expect(log.state.get()).toBe(log.state.get())
  })

  test('a kick shows as one line on either side, and one row draws it', async () => {
    const asked: unknown[] = []
    const here = seat(world(), asked)
    if (isUnsupported(here)) throw new Error(here.line)
    expect(here.state.get().filters).toBe(hosted)
    const found = here.entries({ ...NO_FILTERS, group: 'member' })
    const stop = found.subscribe(() => {})
    await flush()
    let entries: LogEntry[] = []
    found.get().map(v => (entries = v.items))
    stop()
    expect(entries).toHaveLength(1)
    if (hosted) expect(asked).toEqual([{ action: 'member' }])
    const { account, app } = world().ann
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <LogRow entry={entries[0]} />
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('data-log-entry')
    expect(html).toContain('Ann')
    expect(html).toContain('Bob')
  })
})
