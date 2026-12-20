import { expect, test } from 'bun:test'
import { jsBuild, wasmBuild } from './helpers/perms'
import { catalog } from '../identity/rules'

test('permission presets include only personal permissions', () => {
  const { read, write } = catalog()
  expect(read).toContain('messages.read')
  expect(read).not.toContain('messages.send')
  expect(write).toContain('messages.send')
  expect(read.every(s => write.includes(s))).toBe(true)
  for (const scope of ['openid', 'admin', 'encrypted.send', 'offline_access']) {
    expect(write).not.toContain(scope)
  }
})

test('the fallback and the startup module give the same account rules', async () => {
  const [wasm, fallback] = await Promise.all([wasmBuild(), jsBuild()])
  const app = JSON.stringify({ allowed: ['servers', 'messages.send'], optional: ['servers'] })
  const asked = JSON.stringify(['messages.send', 'admin'])
  const check = (rules: typeof wasm) => [
    rules.identity_catalog(),
    rules.identity_consent(asked, false),
    rules.identity_initial(asked, app, false),
    rules.identity_needs_servers(asked),
    rules.identity_toggle(asked, 'servers', false, app),
    rules.identity_methods('["phrase","totp"]', true),
    rules.identity_grant(
      'null',
      JSON.stringify({
        scopes: ['servers'],
        servers: [],
        joins: [],
        host: 'example.com',
        applicationRev: 1,
        webhook: false,
        fromClient: false,
      })
    ),
    rules.identity_protection_mode(true, true),
  ]
  expect(check(wasm)).not.toContain(undefined)
  expect(check(wasm)).toEqual(check(fallback))
})
