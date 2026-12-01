import { afterEach, beforeEach, expect, test } from 'bun:test'
import { createHash } from 'node:crypto'
import { mkdtempSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { reuseFallback } from './wasm_js'

const stamp = '// RChat wasm-js input-and-tools '
const body = 'export const value = 12\n'
const digest = createHash('sha256').update(body).digest('hex')
const valid = `${stamp}${digest}\n${body}`
let dir: string
let published: string
let cached: string

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'rchat-fallback-'))
  published = join(dir, 'public.js')
  cached = join(dir, 'profile.js')
})
afterEach(() => rmSync(dir, { recursive: true, force: true }))

test('restores the validated Cargo profile when public output is missing or damaged', async () => {
  await Bun.write(cached, valid)
  expect(await reuseFallback(published, cached, stamp)).toBe(true)
  expect(await Bun.file(published).text()).toBe(valid)
  await Bun.write(published, valid + 'damaged')
  expect(await reuseFallback(published, cached, stamp)).toBe(true)
  expect(await Bun.file(published).text()).toBe(valid)
  expect(readdirSync(dir).sort()).toEqual(['profile.js', 'public.js'])
})

test('rebuilds when the input, tools or cached payload differ', async () => {
  expect(await reuseFallback(published, cached, stamp)).toBe(false)
  await Bun.write(cached, valid)
  expect(await reuseFallback(published, cached, '// RChat wasm-js changed ')).toBe(false)
  await Bun.write(cached, valid + 'damaged')
  expect(await reuseFallback(published, cached, stamp)).toBe(false)
  expect(await Bun.file(published).exists()).toBe(false)
})

test('explicit inputs can reuse their published output without a Cargo cache', async () => {
  expect(await reuseFallback(published, undefined, stamp)).toBe(false)
  await Bun.write(published, valid)
  expect(await reuseFallback(published, undefined, stamp)).toBe(true)
  expect(readdirSync(dir)).toEqual(['public.js'])
})
