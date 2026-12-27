import { beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { CopyList, CopySummary } from '../../components/admin/infrastructure_copies'
import { DomainSummary, DomainsSection } from '../../components/admin/infrastructure_domains'
import {
  AddressSettings,
  CardDetails,
  MeshControls,
} from '../../components/admin/infrastructure_networks'
import { GroupList } from '../../components/admin/infrastructure_placement'
import { StorageRules } from '../../components/admin/infrastructure_storage'
import { registerAppActions } from '../actions'
import { paletteCtx } from '../actions/ctx'
import { paletteCommands } from '../actions/palette'
import { infrastructureRows } from '../admin/infrastructure'
import {
  arnsName,
  meshChanges,
  meshLimits,
  type Infrastructure,
  type MeshOptions,
} from '../admin/infrastructure_networks'
import {
  groupKeyError,
  placementChanges,
  placementTags,
  type PlacementGroup,
  type SiteCopy,
} from '../admin/infrastructure_placement'
import {
  checkStorageEdit,
  editRule,
  fileLabels,
  publicCopy,
  storageOperation,
  storageStatus,
  type StorageRule,
  type StorageStatus,
} from '../admin/infrastructure_storage'
import { createApi } from '../api'
import { ops } from '../api/gen'
import { Secret } from '../secret'
import { adminPath, parsePath } from '../view'
import { me } from './fixtures'
import { testAccount } from './test_account'

beforeAll(registerAppActions)
const noop = () => {}
const row = (name: StorageRule['class']): StorageRule => ({
  class: name,
  allowed: ['instance', 'ipfs', 'peers', 'own'],
  default: 'instance',
  forced: null,
  clear_when_public: false,
  tiers: null,
  also_pin_remote: false,
})
const storage = {
  backend: 'database',
  ready: ['instance'],
  filecoin: {
    enabled: true,
    min_mib: 4,
    spend_cap_month: 0,
    committed_month: null,
    minimum_exceeds_upload_limit: false,
    local_staging: false,
    warm: 'wallet_required',
    cold: 'unavailable',
    schedules: [],
  },
  placement: {
    v: 1,
    rows: (Object.keys(fileLabels) as StorageRule['class'][]).map(key =>
      key === 'client_build'
        ? { ...row(key), default: 'ipfs', allowed: ['ipfs'], clear_when_public: true }
        : row(key)
    ),
  },
  overridden_servers: 2,
} satisfies StorageStatus
const mesh: MeshOptions = {
  mesh: false,
  mesh_uplink: false,
  mesh_rate_secs: 120,
  mesh_days_kept: 30,
  mesh_days_ahead: 7,
  mesh_held_per_hour: 600,
  mesh_uplink_per_min: 120,
}
const data = {
  domains: ['chat.example.org'],
  copies: { id: null, dedicated: false, tags: [] },
  addresses: { enabled: false, arns: false, renew_days: 7 },
  card: null,
  storage,
  mesh,
  locked: ['mesh', 'mesh_rate_secs'],
} satisfies Infrastructure

test('operator shortcuts require a signed-in site administrator and have real admin routes', () => {
  const account = testAccount('alice')
  const ids = infrastructureRows.map(r => r.section + '.open')
  const shortcuts = (admin: boolean, guest = false) => {
    const ctx = paletteCtx(
      {
        ...account.store.getState(),
        token: Secret.of('token'),
        me: me('alice', { is_site_admin: admin }),
        guest,
      },
      account
    )
    return paletteCommands(ctx)
      .map(c => c.id)
      .filter(id => ids.includes(id))
      .sort()
  }
  expect(shortcuts(false)).toEqual([])
  expect(shortcuts(true, true)).toEqual([])
  expect(shortcuts(true)).toEqual([...ids].sort())
  for (const { section } of infrastructureRows) {
    const item =
      section === 'domains'
        ? '41'
        : section === 'copies'
          ? 'gw-1'
          : section === 'placement'
            ? 'town'
            : null
    expect(parsePath(adminPath(section, item))).toEqual({ kind: 'admin', section, item })
  }
})

test('domain details show file management, visibility and counts without claiming verification', () => {
  const domain = {
    id: 41,
    host: 'staff.example.org:8443',
    label: 'Staff',
    primary: false,
    source: 'file',
    state: 'active',
    listed: false,
    sessions: 10,
    accounts: 8,
    checked_at: null,
    verified_at: null,
    created_at: 100,
    forced: true,
    signup_profile: 'Students',
    cap_profile: 'Limited',
    cap_profile_id: 17,
    signin_rule: 'profiles',
    overrides: ['registration'],
  }
  const html = renderToStaticMarkup(<DomainSummary domain={domain} detail />)
  expect(html).toContain('Config file · Unlisted')
  expect(html).toContain('10 sessions · 8 accounts created here')
  expect(html).toContain('Selected profiles')
  expect(html).toContain('Session cap')
  expect(html).toContain('No verification recorded')
  expect(html).toMatch(/class="streamer[^"]*">staff.example.org:8443/)
  expect(html).not.toContain('href=')
  expect(renderToStaticMarkup(<DomainsSection item="0" />)).toContain('Invalid domain identifier')
})

test('placement tags match server syntax and reject duplicate keys and excess tags', () => {
  expect(placementTags('')).toEqual([])
  expect(placementTags('pool=big, zone=eu-1 node=gw_1.local')).toEqual([
    'pool=big',
    'zone=eu-1',
    'node=gw_1.local',
  ])
  for (const invalid of [
    'pool',
    'a==b',
    'a=1,a=2',
    'A=b',
    'a=' + 'x'.repeat(64),
    Array.from({ length: 9 }, (_, n) => 'k' + n + '=v').join(','),
  ])
    expect(placementTags(invalid)).toBeNull()
  for (const key of ['default', '../x', 'UPPER', 'a'.repeat(33)])
    expect(groupKeyError(key, [])).not.toBeNull()
  expect(groupKeyError('eu-team-1', [])).toBeNull()
})

test('a requested private stream shows the server fallback, eligible copies and group cap', () => {
  const group: PlacementGroup = {
    key: 'town',
    name: 'Town hall',
    note: '',
    require: ['pool=big'],
    prefer: [],
    store: null,
    apps_db: null,
    servers: 3,
    realtime: 'own',
    effective_realtime: 'shared',
    workers: [{ role: 'gateway', eligible: ['gw-default'], fallback: true }],
  }
  expect(groupKeyError(group.key, [group])).toContain('taken')
  const next = {
    name: group.name,
    note: 'Updated note',
    realtime: 'own' as const,
    require: ['pool=big'],
    prefer: [],
  }
  expect(placementChanges(group, next)).toEqual({ note: 'Updated note' })
  const routed = { ...group, store: 'archive', apps_db: 'east' }
  expect(placementChanges(routed, next)).toEqual({ note: 'Updated note' })
  expect(placementChanges(routed, { ...next, note: '', store: null, apps_db: 'west' })).toEqual({
    store: null,
    apps_db: 'west',
  })
  expect(placementChanges(group, { ...next, note: '', require: [] })).toEqual({ require: [] })
  const html = renderToStaticMarkup(
    <GroupList data={{ groups: [group], group_limit: 1, own_limit: 2 }} />
  )
  expect(html).toContain('Using the shared stream now')
  expect(html).toContain('Using fallback copies')
  expect(html).toContain('gw-default')
  expect(html).toContain('Own realtime 1 of 2')
  const controlled = (servers_locked: boolean) =>
    renderToStaticMarkup(
      <GroupList
        data={{
          groups: [{ ...group, locked: true, servers_locked }],
          group_limit: 2,
          own_limit: 2,
        }}
      />
    )
  expect(controlled(true)).toContain(
    'Group settings and membership are managed in the config file.'
  )
  expect(controlled(false)).toContain('You can move servers here.')
  expect(html).toMatch(/<button[^>]+disabled[^>]*>[^]*?New group/)
})

test('copy inventory distinguishes older origins from draining copies with a pool budget', () => {
  const copy: SiteCopy = {
    id: 'gw-1',
    origin: 7,
    roles: ['gateway'],
    tags: ['pool=big'],
    stores: ['file-west'],
    app_labels: ['app-west'],
    dedicated: true,
    draining: true,
    started_at: 100,
    sockets: 21,
    pool: 50,
    version: '0.9.7',
    api_version: '1',
    schema_version: 31,
    placement: 1,
    older: false,
    streams: [],
    updated_at: 101,
    views: {},
  }
  const html = renderToStaticMarkup(
    <CopyList
      data={{
        copies: [
          copy,
          { ...copy, id: 'origin-8', origin: 8, older: true, draining: false, started_at: 0 },
        ],
        cursor: null,
        pool_total: 50,
        pool_limit: 40,
        clusters: [{ cluster: 'eu', copies: 2, connections: 50 }],
      }}
    />
  )
  expect(html).toContain('Draining')
  expect(html).toContain('Older copy')
  expect(html).toContain('Over the database limit')
  expect(html).toContain('21 sockets')
  const detail = renderToStaticMarkup(<CopySummary copy={copy} detail />)
  expect(detail).toContain('file-west')
  expect(detail).toContain('app-west')
})

test('storage refuses incomplete or newer rules instead of replacing what the editor cannot read', () => {
  const { rows } = storage.placement
  expect(storageStatus.parse(storage).ok).toBe(true)
  for (const replacement of [
    rows.slice(1),
    [rows[1], ...rows.slice(1)],
    [{ ...rows[0], class: 'future' }, ...rows.slice(1)],
    [{ ...rows[0], allowed: ['instance', 'future'] }, ...rows.slice(1)],
    [{ ...rows[0], future: 1 }, ...rows.slice(1)],
    [{ ...rows[0], tiers: { warm_after_days: 5, cold_after_days: 5 } }, ...rows.slice(1)],
    [{ ...rows[0], allowed: ['instance', 'instance'] }, ...rows.slice(1)],
  ])
    expect(storageStatus.parse({ ...storage, placement: { v: 1, rows: replacement } }).ok).toBe(
      false
    )
  expect(storageStatus.parse({ ...storage, placement: { v: 2, rows } }).ok).toBe(false)
})

test('the storage request checks the full wire table before a decoder can discard fields', async () => {
  const api = createApi('/api')
  const calls: unknown[] = []
  const request = storageOperation(ops.admin_infrastructure)
  const save = storageOperation(ops.admin_update_infrastructure)
  let reply: Infrastructure = data
  api.send = async (method, path, body) => {
    calls.push([method, path, body])
    return Response.json(reply)
  }
  expect(await api.call(request, {})).toEqual({ locked: data.locked, storage })
  const reset = { storage_placement: 'default' }
  expect((await api.call(save, { body: reset })).storage).toEqual(storage)
  expect(calls).toEqual([
    ['GET', '/admin/infrastructure', undefined],
    ['PATCH', '/admin/infrastructure', reset],
  ])
  const rows = storage.placement.rows.map(row =>
    row.class === 'backup' ? { ...row, future_policy: 'keep' } : row
  )
  reply = { ...data, storage: { ...storage, placement: { v: 1, rows } } }
  expect((await api.call(ops.admin_infrastructure, {})).storage).toEqual(storage)
  await expect(api.call(request, {})).rejects.toThrow()
  await expect(api.call(save, { body: reset })).rejects.toThrow()
})

test('a storage edit preserves every other row and cannot force, expose or opt into an unavailable store', () => {
  const { rows } = storage.placement
  const original = rows[0]
  for (const patch of [
    { forced: 'ipfs' },
    { default: 'ipfs' },
    { allowed: ['instance', 'arweave'] },
    { clear_when_public: true },
    { allowed: ['peers'] },
  ] as Partial<StorageRule>[])
    expect(editRule(storage, { ...original, ...patch })).toBeNull()
  const changed = { ...original, forced: 'instance' as const }
  expect(editRule(storage, changed)).toBe(
    JSON.stringify({ v: 1, rows: [changed, ...rows.slice(1)] })
  )
  expect(rows[0].forced).toBeNull()
  expect(publicCopy(row('history_archive'), 'arweave')).toBe(false)
  expect(publicCopy(row('history_archive'), 'ipfs')).toBe(true)
  expect(editRule(storage, { ...row('account_picture'), clear_when_public: true })).toBeNull()
})

test('read-only storage shows the active backend, override count and all classes', () => {
  const html = renderToStaticMarkup(<StorageRules status={storage} locked saved={noop} />)
  expect(html).toContain('Ready for hosted uploads · This site')
  expect(html).toContain('Servers with overridden choices · 2')
  expect(html).not.toContain('Edit rule')
  for (const label of Object.values(fileLabels)) expect(html).toContain(label)
})

test('a whole-table write stops on an intervening change, a removed destination or a new lock', () => {
  expect(() => checkStorageEdit(storage, data)).not.toThrow()
  expect(() => checkStorageEdit(storage, { ...data, locked: ['storage_placement'] })).toThrow(
    'configuration'
  )
  expect(() => checkStorageEdit(storage, { ...data, storage: { ...storage, ready: [] } })).toThrow(
    'refresh'
  )
  const rows = storage.placement.rows.map(r =>
    r.class === 'backup' ? { ...r, forced: 'instance' as const } : r
  )
  expect(() =>
    checkStorageEdit(storage, { ...data, storage: { ...storage, placement: { v: 1, rows } } })
  ).toThrow('refresh')
})

test('mesh edits are sparse, respect locks, reject invalid limits and keep uplink opt-in separate', () => {
  expect(meshChanges(mesh, {}, [])).toEqual({})
  expect(meshChanges(mesh, { mesh: true }, [])).toEqual({ mesh: true })
  expect(meshChanges({ ...mesh, mesh: true }, { mesh: false, mesh_rate_secs: '120' }, [])).toEqual({
    mesh: false,
  })
  expect(
    meshChanges(mesh, { mesh: true, mesh_rate_secs: '20', mesh_days_kept: '7' }, data.locked)
  ).toEqual({ mesh_days_kept: 7 })
  for (const { key, min, max } of meshLimits) {
    for (const value of ['', String(min - 1), String(max + 1), '10.5', '1e2'])
      expect(meshChanges(mesh, { [key]: value }, [])).toBeNull()
    for (const value of [min, max])
      expect(meshChanges(mesh, { [key]: String(value) }, [])).toEqual({ [key]: value })
  }
  const html = renderToStaticMarkup(<MeshControls data={data} saved={noop} />)
  for (const key of Object.keys(mesh)) expect(html).toContain('id="row-' + key + '"')
  expect(html).toContain('Set by server configuration')
  expect(html).not.toContain(' checked=')
})

test('network status shows the answering copy and listed addresses without linking or probing them', () => {
  const site = {
    ...data,
    copies: { id: 'gw-1', tags: ['pool=big'], dedicated: true },
    domains: ['chat.example.org', 'team.example.org:8443'],
  }
  const html = renderToStaticMarkup(<AddressSettings data={site} refresh={noop} />)
  expect(html).toContain('Dedicated copy')
  for (const value of ['gw-1', 'pool=big', ...site.domains]) expect(html).toContain(value)
  expect(html).not.toContain('href=')
  expect(html).not.toContain('src=')
})

test('card renewal stays unavailable while off, and signed metadata does not assert public pinning', () => {
  const off = renderToStaticMarkup(<AddressSettings data={data} refresh={noop} />)
  expect(off).toContain('Address cards are off')
  expect(off).not.toContain('Renew')
  const card = {
    anchor: false,
    seq: 5,
    issued: 1,
    expires: 2,
    cid: 'bafy',
    kid: 'signer',
    client_cid: 'build',
    self_built: true,
  }
  const html = renderToStaticMarkup(<CardDetails card={card} />)
  expect(html).toContain('Live card · Sequence 5')
  expect(html).toContain('Expired')
  expect(html).toContain('no verified official release manifest')
  expect(html).not.toContain('href=')
  expect(arnsName(' CHAT_Site-1 ')).toBe('chat_site-1')
  for (const name of ['chat.eth', '..', '/admin/', 'under__name', '-test', 'bad_', 'a'.repeat(64)])
    expect(arnsName(name)).toBeNull()
})
