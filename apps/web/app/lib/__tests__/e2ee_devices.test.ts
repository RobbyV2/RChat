import { expect, test } from 'bun:test'
import type { Device } from '../api/gen'
import { alarmText, applicationOf, deviceLabel, unapprovedAlarms } from '../e2ee/devices'
import { alarms, E2EE_EMPTY } from '../slices/e2ee'
import type { RChatState } from '../store_types'

const device = (o: Partial<Device>): Device => ({
  id: 'ab'.repeat(16),
  username: 'alice',
  kind: 'device',
  signature_pub: '',
  history_pub: '',
  cert: null,
  chat_list: null,
  label: 'Phone',
  state: 'pending',
  revoked_reason: null,
  created_at: 1_700_000_000,
  approved_at: null,
  revoked_at: null,
  ...o,
})

test('alarms come from commits, not from e2ee_device events', () => {
  const pending = device({})
  const state = (holds: RChatState['e2ee']['holds']) =>
    ({
      e2ee: {
        ...E2EE_EMPTY,
        device: { id: 'ff'.repeat(16), state: 'active' },
        own: [pending],
        holds,
      },
    }) as unknown as RChatState
  expect(alarms(state({}).e2ee)).toEqual([])
  const leaf = {
    leaf: 1,
    kind: 'd' as const,
    username: 'alice',
    device: pending.id,
    signaturePub: '',
    changedKey: false,
  }
  const held = { g1: { dmUnapproved: [], ownUnapproved: [leaf], serverUnapproved: 0 } }
  expect(alarms(state(held).e2ee)).toEqual([
    { kind: 'own_unapproved', at: pending.created_at, device: pending.id, label: 'Phone' },
  ])
  expect(unapprovedAlarms([leaf], [{ ...pending, state: 'active' }])).toEqual([])
  const asPending = state(held)
  asPending.e2ee.device = { id: 'ff'.repeat(16), state: 'pending' }
  expect(alarms(asPending.e2ee)).toEqual([])
})

test('a device is named by its browser and system, and alarms read as sentences', () => {
  expect(
    deviceLabel('Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0')
  ).toBe('Firefox on Linux')
  expect(deviceLabel('Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Safari/604.1')).toBe(
    'Safari on iOS'
  )
  expect(deviceLabel('')).toBe('Browser')
  expect(alarmText({ kind: 'own_unapproved', at: 1 }, 'May 1')).toBe(
    "A device you haven't approved can read your messages: Unnamed device, added May 1."
  )
  expect(alarmText({ kind: 'own_key_replaced', at: 1, label: 'Laptop' }, 'May 1')).toContain(
    'replaced on May 1 by Laptop'
  )
})

test('only a v2 certificate names the application', () => {
  const cert = {
    v: 2,
    app: { id: 'pixel', name: 'Pixel Board' },
    identity_seq: 2,
    issued_at: 1,
    sig: 'sig',
  }
  expect(applicationOf(device({ cert }))).toEqual(cert.app)
  const older = { ...cert, v: 1 }
  const empty = { ...cert, app: { ...cert.app, name: '' } }
  for (const cert of [older, empty, null]) expect(applicationOf(device({ cert }))).toBeNull()
})
