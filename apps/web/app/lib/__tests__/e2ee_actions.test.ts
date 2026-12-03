import { afterAll, beforeAll, expect, test } from 'bun:test'
import { registerAppActions } from '../actions'
import { ctxFor, paletteCtx } from '../actions/ctx'
import { itemFor } from '../actions/menu'
import { paletteCommands } from '../actions/palette'
import { actionById, allActions } from '../actions/registry'
import type { Target } from '../actions/types'
import { useStore } from '../store'
import type { RChatState } from '../store_types'
import { dmWith, me, member, user } from './fixtures'

const g = globalThis as unknown as Record<string, unknown>
const real = { Worker: g.Worker, RTCRtpScriptTransform: g.RTCRtpScriptTransform }

// The encryption commands of DMs and devices, by the action that carries each, with its scope.
const COMMANDS: [string, string, string][] = [
  ['dmEncryptNext', 'e2ee_dm_encrypt_next', 'dm'],
  ['dmDefault', 'e2ee_dm_default', 'global'],
  ['dmTimer', 'disappearing_timer', 'dm'],
  ['callEncrypted', 'e2ee_call_encrypted', 'dm'],
  ['callPlain', 'e2ee_call_plain', 'dm'],
  ['callSwitchMode', 'e2ee_call_switch_mode', 'dm'],
  ['callRefreshKeys', 'e2ee_call_refresh_keys', 'dm'],
  ['verifyPerson', 'e2ee_verify_person', 'member'],
  ['safetyNumber', 'e2ee_safety_number', 'member'],
  ['approveDevice', 'e2ee_approve_device', 'global'],
  ['rotateNow', 'e2ee_rotate_now', 'dm'],
  ['exportKeys', 'e2ee_export_keys', 'global'],
  ['importKeys', 'e2ee_import_keys', 'global'],
  ['devices', 'e2ee_devices', 'global'],
]

// The settings entries of `/`, each a toggle or the control it opens.
const SLASH: [string, string, boolean][] = [
  ['Send only to verified devices', 'verifiedonly', true],
  ['Only approved devices can read', 'approvedonly', true],
  ['Require encrypted calls', 'encryptedcalls', true],
  ['Search encrypted messages', 'encryptedsearch', true],
  ['Show message text in notifications', 'notifytext', true],
  ['Forget keys older than...', 'forgetkeys', false],
]

const dm = dmWith(9, user('bob'))

const state = (call: RChatState['e2ee']['call'] = null): Partial<RChatState> => {
  const s = useStore.getState()
  return {
    me: me('alice'),
    guest: false,
    settings: { ...s.settings, e2ee: true },
    dms: [dm],
    call: null,
    view: { kind: 'dm', dmId: 9 } as RChatState['view'],
    e2eeCallChoice: () => 'encrypted' as never,
    e2ee: {
      ...s.e2ee,
      device: { id: 'a1', state: 'active' } as RChatState['e2ee']['device'],
      own: [
        { id: 'a1', state: 'active' },
        { id: 'a2', state: 'pending' },
      ] as RChatState['e2ee']['own'],
      holdsKey: true,
      modes: { ...s.e2ee.modes, dms: { 9: { encrypt: true, ever: true } } },
      dms: { 9: 'g9' },
      groups: { g9: { state: 'live' } } as unknown as RChatState['e2ee']['groups'],
      call,
    },
  }
}

beforeAll(() => {
  g.Worker = class {}
  g.RTCRtpScriptTransform = class {}
  registerAppActions()
  // An account's stored DM choices load when it signs in, so it signs in before a test sets its own.
  useStore.setState({ me: me('alice'), guest: false })
})

afterAll(() => {
  g.Worker = real.Worker
  g.RTCRtpScriptTransform = real.RTCRtpScriptTransform
})

test('every command is registered with its scope', () => {
  for (const [, id, scope] of COMMANDS) expect([id, actionById(id)?.scope]).toEqual([id, scope])
})

test('the settings entries of / exist and toggle', () => {
  useStore.setState(state())
  const commands = paletteCommands(paletteCtx(useStore.getState()))
  for (const [title, slash, toggle] of SLASH) {
    const a = allActions().find(x => x.slash === slash)
    expect(a?.title).toBe(title)
    expect(!!a?.checked).toBe(toggle)
    expect(commands.some(c => c.slash === slash)).toBe(true)
  }
})

const reach = (id: string, target: Target) => {
  const ctx = ctxFor(useStore.getState(), target, 'menu')
  return itemFor(id, { ...ctx, dm: target.kind === 'dm' ? target.dm : ctx.dm }) !== null
}

test('each scoped command is in its right-click and long-press menu', () => {
  const sidebar: Target = { kind: 'dm', dm, where: 'sidebar' }
  const header: Target = { kind: 'dm', dm, where: 'header' }
  const bob: Target = { kind: 'member', user: member('bob'), server: 's', where: 'list' }
  useStore.setState(state())
  for (const id of [
    'e2ee_dm_encrypt_next',
    'disappearing_timer',
    'e2ee_call_encrypted',
    'e2ee_call_plain',
    'e2ee_rotate_now',
    'e2ee_search_dm',
    'e2ee_verify_person',
    'e2ee_safety_number',
  ]) {
    expect([id, reach(id, sidebar), reach(id, header)]).toEqual([id, true, true])
  }
  expect(reach('e2ee_verify_person', bob)).toBe(true)
  expect(reach('e2ee_safety_number', bob)).toBe(true)
  useStore.setState(
    state({ dm: 9, mode: 'e2ee', ring: null, switchTo: 'plain' } as RChatState['e2ee']['call'])
  )
  for (const id of ['e2ee_call_refresh_keys', 'e2ee_call_switch_mode'])
    expect([id, reach(id, header), reach(id, sidebar)]).toEqual([id, true, true])
})
