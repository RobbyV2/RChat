import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import {
  bindings,
  bindingsFile,
  constants,
  constantsFile,
  limits,
  limitsFile,
} from '../../../../../scripts/p2p_bindings'
import { P2P_MODULE } from '../p2p/core_load'
import { built } from './helpers/perms'

test('the P2P client uses the public types of the built Rust module', async () => {
  const generated = await bindings(readFileSync(built(`${P2P_MODULE}.d.ts`), 'utf8'))
  const checked = readFileSync(bindingsFile, 'utf8')
  if (checked !== generated)
    throw new Error('Run bun scripts/p2p_bindings.ts to refresh the P2P types')
  expect(checked).toBe(generated)
})

test('the page uses the Rust ACL record version, wire bits and channel layout constants', async () => {
  expect(readFileSync(constantsFile, 'utf8')).toEqual(await constants())
})

test('the page uses the device limits registry embedded in Rust', async () => {
  expect(readFileSync(limitsFile, 'utf8')).toEqual(await limits())
})
