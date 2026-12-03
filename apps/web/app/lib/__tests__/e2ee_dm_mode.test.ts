import { expect, test } from 'bun:test'
import {
  DM_MODES,
  OWN_SENDS_MAX,
  decide,
  dmModesValue,
  holdText,
  localOf,
  ownSendCheck,
  parseDmModes,
  toggle,
  withLocal,
  withOwnSend,
  type DmView,
  type HoldReason,
} from '../e2ee/dm_mode'

const ready: DmView = {
  switchOn: true,
  known: true,
  peerHasDevice: true,
  trustedAek: true,
  paused: false,
  keyChanged: false,
  blocked: false,
  unverified: false,
  file: false,
  ready: true,
  elsewhere: false,
}

test('the lock starts from the local default and never from server data', () => {
  expect(toggle(localOf(DM_MODES, 7), ready, 'bob')).toEqual({ on: true, disabled: null })
  const off = withLocal(DM_MODES, 7, { encrypt: false })
  expect(toggle(localOf(off, 7), ready, 'bob').on).toBe(false)
  expect(toggle(localOf({ ...DM_MODES, def: false }, 8), ready, 'bob').on).toBe(false)
  expect(toggle(localOf(DM_MODES, 7), { ...ready, peerHasDevice: false }, 'bob')).toEqual({
    on: false,
    disabled: "bob hasn't set up encryption",
  })
  expect(toggle(localOf(DM_MODES, 7), { ...ready, switchOn: false }, 'bob').disabled).toBe(
    'Encryption is turned off'
  )
})

test('each reason holds a send that should be encrypted, and none is remembered', () => {
  const cases: [Partial<DmView>, HoldReason][] = [
    [{ switchOn: false }, 'switch_off'],
    [{ ready: false }, 'not_ready'],
    [{ elsewhere: true }, 'elsewhere'],
    [{ peerHasDevice: false, trustedAek: false }, 'no_devices'],
    [{ file: true }, 'file'],
    [{ paused: true }, 'paused'],
    [{ keyChanged: true }, 'key_changed'],
    [{ blocked: true }, 'blocked'],
    [{ unackedDevice: 'd1' }, 'new_device'],
    [{ unverified: true }, 'unverified'],
  ]
  const stored = { encrypt: true, ever: true }
  for (const [v, reason] of cases) {
    expect(decide(stored, true, { ...ready, ...v })).toEqual({ hold: reason, quiet: false })
    expect(holdText(reason, 'bob').length).toBeGreaterThan(0)
  }
  expect(decide(stored, true, ready)).toEqual({ send: 'encrypted' })
  expect(decide(stored, true, { ...ready, known: false })).toEqual({
    hold: 'not_ready',
    quiet: false,
  })
  expect(decide(stored, false, ready)).toEqual({ send: 'plain' })
})

test('a known key without devices holds as missing devices', () => {
  const v = { ...ready, peerHasDevice: false, trustedAek: true }
  expect(decide({ encrypt: true, ever: false }, true, v)).toEqual({
    hold: 'devices_missing',
    quiet: false,
  })
})

test('with the lock unusable only an earlier choice here holds', () => {
  const off = { ...ready, switchOn: false }
  expect(decide(undefined, false, off)).toEqual({ send: 'plain' })
  expect(decide({ encrypt: false, ever: false }, false, off)).toEqual({ send: 'plain' })
  expect(decide({ encrypt: false, ever: true }, false, off)).toEqual({
    hold: 'switch_off',
    quiet: false,
  })
  const stranger = { ...ready, peerHasDevice: false, trustedAek: false }
  expect(decide(undefined, true, stranger)).toEqual({ send: 'plain' })
})

test('an own encrypted send that comes back plain is a downgrade', () => {
  let m = DM_MODES
  for (let i = 0; i < OWN_SENDS_MAX + 5; i++) m = withOwnSend(m, 3, i)
  expect(m.own[3]).toHaveLength(OWN_SENDS_MAX)
  expect(ownSendCheck(m.own[3], { id: 10 })).toBe('downgrade')
  expect(ownSendCheck(m.own[3], { id: 10, e2ee: {} })).toBe('ok')
  expect(ownSendCheck(m.own[3], { id: 2 })).toBe('ok')
})

test('stored choices read back, and bad data reads as the defaults', () => {
  const m = withOwnSend(withLocal({ ...DM_MODES, def: false }, 4, { ever: true }), 4, 99)
  expect(parseDmModes(dmModesValue(m))).toEqual(m)
  expect(parseDmModes('nonsense')).toEqual(DM_MODES)
  expect(parseDmModes(JSON.stringify({ v: 2, def: false }))).toEqual(DM_MODES)
  expect(
    parseDmModes(JSON.stringify({ v: 1, dms: { x: { encrypt: true, ever: true }, 5: 'no' } }))
  ).toEqual(DM_MODES)
})
