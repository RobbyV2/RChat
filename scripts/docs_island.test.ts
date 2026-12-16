import { describe, expect, test } from 'bun:test'
import { existsSync, readFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { rebased } from '../docs/scripts/island'

const root = join(import.meta.dir, '..')
const island = join(root, 'docs/src/live')

describe('the docs island', () => {
  test('points a module-relative URL from the island to the file it names', () => {
    const file = join(root, 'apps/web/app/lib/platform/web_solver.ts')
    expect(
      rebased(island, file, "new Worker(new URL('../trust/worker.ts', import.meta.url))")
    ).toBe("new Worker(new URL('../../../apps/web/app/lib/trust/worker.ts', import.meta.url))")
    expect(rebased(island, join(island, 'a.ts'), 'new URL("./b.js", import.meta.url)')).toBe(
      'new URL("./b.js", import.meta.url)'
    )
  })

  test('leaves other URLs alone', () => {
    const file = join(root, 'apps/web/public/wasm/rchat_wasm.js')
    for (const text of [
      "new URL('rchat_wasm_bg.wasm', import.meta.url)",
      "new URL('../x.js', location.href)",
      "new URL('https://example.com/x.js', import.meta.url)",
    ])
      expect(rebased(island, file, text)).toBe(text)
  })

  test('every worker the docs take in from the app is found from the island', () => {
    const file = join(root, 'apps/web/app/lib/platform/web_solver.ts')
    const urls = [
      ...rebased(island, file, readFileSync(file, 'utf8')).matchAll(
        /new URL\('([^']+)', import\.meta\.url\)/g
      ),
    ].map(m => m[1]!)
    expect(urls.length).toBeGreaterThan(0)
    for (const url of urls) expect(existsSync(resolve(island, url))).toBe(true)
    expect(dirname(resolve(island, urls[0]!))).toBe(join(root, 'apps/web/app/lib/trust'))
  })
})
