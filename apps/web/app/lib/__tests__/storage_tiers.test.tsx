import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { FilecoinControls, TierEditor, TierSummary } from '../../components/admin/storage_tiers'
import {
  checkStorageEdit,
  editRule,
  ruleProblem,
  type StorageRule,
  type StorageStatus,
} from '../admin/infrastructure_storage'
import {
  filecoinChanges,
  filecoinStatus,
  sameTierPolicy,
  tierLimits,
  type FilecoinStatus,
} from '../admin/storage_tiers'

const initial: FilecoinStatus = {
  enabled: true,
  min_mib: 4,
  spend_cap_month: 0,
  committed_month: null,
  minimum_exceeds_upload_limit: false,
  local_staging: false,
  warm: 'wallet_required',
  cold: 'unavailable',
  schedules: [],
}
const off: FilecoinStatus = { ...initial, enabled: false, warm: 'off', cold: 'off' }
const attachment: StorageRule = {
  class: 'attachment',
  allowed: ['instance', 'ipfs'],
  default: 'instance',
  forced: null,
  clear_when_public: false,
  tiers: null,
  also_pin_remote: false,
}
const voice: StorageRule = { ...attachment, class: 'voice_message' }
const storage = (filecoin: FilecoinStatus): StorageStatus => ({
  backend: 'database',
  ready: ['instance'],
  placement: { v: 1, rows: [attachment, voice] },
  overridden_servers: 0,
  filecoin,
})
const schedule = {
  class: 'attachment',
  warm_read_by: 1700000000,
  cold_read_by: 1690000000,
  excluded_temporary_pins: 2,
}
const scheduled = { ...attachment, tiers: { warm_after_days: 30, cold_after_days: 180 } }

test('tier limits are sparse, pinned independently and do not opt in a class', () => {
  expect(filecoinChanges(initial, {}, [])).toEqual({})
  expect(filecoinChanges(off, { filecoin: true }, [])).toEqual({ filecoin: true })
  expect(filecoinChanges(off, { filecoin_min_mib: '0' }, [])).toEqual({ filecoin_min_mib: 0 })
  expect(
    filecoinChanges(
      initial,
      { filecoin: false, filecoin_spend_cap_month: '10', filecoin_min_mib: '2' },
      ['filecoin', 'filecoin_spend_cap_month']
    )
  ).toEqual({ filecoin_min_mib: 2 })
  for (const { key, max } of tierLimits) {
    for (const text of ['', ' ', '-1', '+1', '1e2', '1.2', String(max + 1)])
      expect(filecoinChanges(initial, { [key]: text }, [])).toBeNull()
    expect(filecoinChanges(initial, { [key]: String(max) }, [])).toEqual({ [key]: max })
  }
})

test('an IPFS schedule requires confirmation and cannot change the store or add a pin', () => {
  const current = storage(initial)
  expect(editRule(current, scheduled)).toBeNull()
  expect(editRule(storage(off), scheduled, true)).toBeNull()
  expect(editRule(current, { ...scheduled, also_pin_remote: true }, true)).toBeNull()
  expect(editRule(current, { ...scheduled, forced: 'ipfs' }, true)).toBeNull()
  expect(editRule(current, { ...scheduled, allowed: ['instance'] }, true)).toBeNull()
  expect(editRule(current, scheduled, true)).toBe(
    JSON.stringify({ v: 1, rows: [scheduled, voice] })
  )
  expect(attachment.tiers).toBeNull()
  const saved: StorageStatus = { ...current, placement: { v: 1, rows: [scheduled, voice] } }
  expect(editRule(saved, attachment)).toBe(JSON.stringify(current.placement))
  const disabled = { ...saved, filecoin: off }
  expect(editRule(disabled, { ...scheduled, allowed: ['instance'] })).toBeNull()
  expect(editRule(disabled, { ...attachment, allowed: ['instance'] })).not.toBeNull()
})

test('cold must follow warm and blank warm input never means immediately', () => {
  const problem = (warm: number, cold: number | null) =>
    ruleProblem({ ...attachment, tiers: { warm_after_days: warm, cold_after_days: cold } })
  expect(problem(0, 1)).toBeNull()
  expect(problem(65535, null)).toBeNull()
  expect(problem(30, 30)).toContain('later')
  expect(problem(30, 20)).toContain('later')
  for (const invalid of [-1, 0.5, NaN, 65536]) {
    expect(problem(invalid, null)).not.toBeNull()
    expect(problem(0, invalid)).not.toBeNull()
  }
})

test('the storage editor checks changes to tier settings and ignores moving cutoffs', () => {
  const before = { ...initial, schedules: [schedule] }
  const later = { ...before, schedules: [{ ...schedule, warm_read_by: 1700000010 }] }
  expect(sameTierPolicy(before, later)).toBe(true)
  const check = (current: FilecoinStatus) =>
    checkStorageEdit(storage(before), { storage: storage(current), locked: [] })
  expect(() => check(later)).not.toThrow()
  expect(() => check(off)).toThrow('refresh')
  expect(() => check({ ...before, spend_cap_month: 1 })).toThrow('refresh')
  expect(filecoinStatus.parse({ ...off, schedules: [schedule] }).ok).toBe(false)
  expect(filecoinStatus.parse({ ...before, cold: 'available' }).ok).toBe(false)
})

test('the operator sees inactive schedules, excluded temporary pins and no simulated rate', () => {
  const current = storage({
    ...initial,
    schedules: [schedule],
    minimum_exceeds_upload_limit: true,
  })
  const controls = (status: StorageStatus) =>
    renderToStaticMarkup(
      <FilecoinControls storage={status} locked={['filecoin_spend_cap_month']} saved={() => {}} />
    )
  const html = controls(current)
  expect(html).toContain('Add a wallet to use Filecoin')
  expect(html).toContain('Cold storage through Filecoin Onchain Cloud isn&#x27;t available yet')
  expect(html).toContain('Committed rate unavailable')
  expect(html).not.toContain('the wallet needs USDFC')
  const paused = controls(storage({ ...initial, warm: 'low_balance', committed_month: '1.25' }))
  expect(paused).toContain(
    'Filecoin storage is paused: the wallet needs USDFC. New files stay on IPFS.'
  )
  expect(paused).toContain('1.25 USDFC per month')
  expect(paused).not.toContain('Add a wallet')
  expect(html).toContain('minimum exceeds this site')
  expect(html).toContain('Set by server configuration')
  expect(html).not.toContain('href=')
  for (const { key } of tierLimits) expect(html).toContain('id="row-' + key + '"')
  expect(controls(storage(off))).not.toContain('Add a wallet')
  const summary = (status: StorageStatus) =>
    renderToStaticMarkup(<TierSummary row={scheduled} status={status} />)
  expect(summary(current)).toContain('Temporary IPFS pins excluded · 2')
  expect(summary(current)).toContain('Cold after 180 days unread')
  expect(summary(storage(off))).toBe('')
  const editor = renderToStaticMarkup(<TierEditor tiers={null} onChange={() => {}} />)
  expect(editor).not.toContain(' checked=')
  expect(editor).not.toContain('Days unread')
})
