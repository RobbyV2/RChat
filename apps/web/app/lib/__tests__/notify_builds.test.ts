import { expect, test } from 'bun:test'
import {
  resolve,
  messageAlert,
  pingToast,
  badgeOf,
  groupKindsShown,
  setMute,
  EMPTY_NOTIFY,
  parseNotify,
  type NotifyScope,
} from '../notify'
import { onRulesReady, ready, unload } from '../perms'
import { jsBuild, loadPerms, wasmBuild } from './helpers/perms'

test('native browser and JavaScript builds agree on expiry, group pings and thread follows', async () => {
  const scope: NotifyScope = { kind: 'channel', id: 4, server: 'S' }
  const prefs = parseNotify(
    JSON.stringify({
      v: 1,
      servers: { S: { muteUntil: 150.5, suppressRoles: true } },
      channels: { 4: { level: 'all' } },
    }),
    100
  )
  try {
    for (const build of [wasmBuild, jsBuild]) {
      await loadPerms(build)
      expect(resolve(prefs, scope, 150)).toEqual({ level: 'all', muted: true })
      const rule = resolve(prefs, scope, 150.5)
      expect(rule).toEqual({ level: 'all', muted: false })
      expect(messageAlert(rule, false, false)).toBe(false)
      expect(messageAlert(rule, false, true)).toBe(true)
      expect(pingToast(rule, true)).toBe(false)
      expect(pingToast(rule, false)).toBe(true)
      expect(groupKindsShown(prefs, 'S', ['role', 'here', 'everyone', 'here'])).toEqual([
        'here',
        'everyone',
        'here',
      ])
    }
  } finally {
    await loadPerms()
  }
})

test('a pending or failed module keeps notifications quiet and a successful retry restores the account rules', async () => {
  const scope: NotifyScope = { kind: 'dm', id: 12 }
  const muted = setMute(EMPTY_NOTIFY, scope, 'forever')
  unload()
  let changed = 0
  const cancel = onRulesReady(() => {
    changed++
  })
  const stop = onRulesReady(() => {
    throw new Error('disposed account')
  })
  stop()
  try {
    const failed = await ready(() => Promise.reject(new Error('offline'))).catch((e: unknown) => e)
    expect(failed).toEqual(new Error('offline'))
    expect(changed).toBe(0)
    expect(messageAlert(resolve(EMPTY_NOTIFY, scope, 1), false)).toBe(false)
    expect(badgeOf(EMPTY_NOTIFY, scope)).toBe(false)
    expect(parseNotify(JSON.stringify(muted), 1)).toEqual(muted)
    await ready(jsBuild)
    expect(changed).toBe(1)
    expect(messageAlert(resolve(EMPTY_NOTIFY, scope, 1), false)).toBe(true)
    expect(messageAlert(resolve(muted, scope, 1), false)).toBe(false)
  } finally {
    cancel()
    await loadPerms()
  }
})
