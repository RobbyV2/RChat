import { expect, test } from 'bun:test'
import { PROTOCOL, REFUSALS } from '../api_errors'
import { catalog } from '../identity/rules'
import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const dir = join(fileURLToPath(new URL('..', import.meta.url)), 'identity')
const files = readdirSync(dir).filter(f => f.endsWith('.ts'))

// The string literals that read as sentences. Header names (X-RChat-...) are not copy.
const copy = (source: string) =>
  [...source.matchAll(/(['"`])((?:\\.|(?!\1).)*)\1/g)]
    .map(m => m[2])
    .filter(s => /[A-Za-z]{3,} [A-Za-z]/.test(s))

test('account identity helpers and their sign-in adapter are present', () => {
  expect(files.sort()).toEqual([
    'application_trial.ts',
    'authorization.ts',
    'binding.ts',
    'consent.ts',
    'device.ts',
    'encrypted_access.ts',
    'grants.ts',
    'link_template.ts',
    'metadata.ts',
    'protections.ts',
    'proxy_setup.ts',
    'rules.ts',
    'second_factor.ts',
    'session_label.ts',
    'sign_in.ts',
    'totp_display.ts',
  ])
})

test('no copy uses an em dash, an en dash or the name of the software', () => {
  const { scopes, requirements } = catalog()
  const lines = [
    ...scopes.map(d => d.line),
    ...requirements.flatMap(r => [r.label, r.step]),
    ...Object.values(PROTOCOL).map(p => p.text),
    ...Object.values(REFUSALS).map(line => line(1)),
  ]
  for (const file of files) {
    const source = readFileSync(join(dir, file), 'utf8')
    expect(/[\u2013\u2014]/.test(source)).toBe(false)
    lines.push(...copy(source))
  }
  for (const text of lines) expect(/[\u2013\u2014]|(?<!X-)RChat/.test(text)).toBe(false)
  expect(lines.length).toBeGreaterThan(120)
})
