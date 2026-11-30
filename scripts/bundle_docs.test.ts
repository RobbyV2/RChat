import { describe, expect, test } from 'bun:test'
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { brotliDecompressSync, gunzipSync } from 'node:zlib'
import { bundled, finish, scriptHash } from '../docs/scripts/finish'
import { skipped } from './bundle_docs'

const read = (path: string) => readFileSync(join(import.meta.dir, '..', path), 'utf8')

describe('docs in the static app', () => {
  test('DOCS_BUILD=off leaves them out, anything else builds them', () => {
    expect(skipped({ DOCS_BUILD: 'off' })).toBe(true)
    expect(skipped({ DOCS_BUILD: ' OFF ' })).toBe(true)
    for (const v of [undefined, '', 'on', '0']) expect(skipped({ DOCS_BUILD: v })).toBe(false)
  })

  test('compressed copies stay out of the app', () => {
    expect(bundled('/x/docs/dist/index.html')).toBe(true)
    expect(bundled('/x/docs/dist/_astro/page.js')).toBe(true)
    expect(bundled('/x/docs/dist/index.html.gz')).toBe(false)
    expect(bundled('/x/docs/dist/index.html.br')).toBe(false)
  })

  test('hosted and bundled docs keep the same page and script hashes', () => {
    const dir = mkdtempSync(join(tmpdir(), 'rchat-bundled-docs-'))
    try {
      const script = 'let a = 1'
      const html = `<script>${script}</script>${'page '.repeat(300)}`
      const page = join(dir, 'index.html')
      const hashes = join(dir, 'script-hashes.txt')
      writeFileSync(page, html)
      finish(dir)
      expect(readFileSync(hashes, 'utf8')).toBe(`${scriptHash(script)}\n`)
      expect(brotliDecompressSync(readFileSync(`${page}.br`)).toString()).toBe(html)
      expect(gunzipSync(readFileSync(`${page}.gz`)).toString()).toBe(html)

      finish(dir, { precompress: false })
      expect(readFileSync(page, 'utf8')).toBe(html)
      expect(readFileSync(hashes, 'utf8')).toBe(`${scriptHash(script)}\n`)
      expect(existsSync(`${page}.br`)).toBe(false)
      expect(existsSync(`${page}.gz`)).toBe(false)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  test('the client build and the app builds bundle them', () => {
    expect(read('package.json')).toContain('bun run build:desktop && bun scripts/bundle_docs.ts')
    const recipes = read('jfiles/src/build.just')
    for (const recipe of ['build-static api_url', 'build-client'])
      expect(recipes.slice(recipes.indexOf(`${recipe}:`)).split('\n\n')[0]).toContain(
        'bun scripts/bundle_docs.ts'
      )
  })
})
