import { describe, expect, test } from 'bun:test'
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { brotliDecompressSync, gunzipSync } from 'node:zlib'
import { finish, scriptHash } from '../docs/scripts/finish'
import { BUILDS } from './build_stamp'
import { bundleDocs, skipped } from './bundle_docs'

const read = (path: string) => readFileSync(join(import.meta.dir, '..', path), 'utf8')

describe('docs in the static app', () => {
  test('DOCS_BUILD=off leaves them out, anything else builds them', () => {
    expect(skipped({ DOCS_BUILD: 'off' })).toBe(true)
    expect(skipped({ DOCS_BUILD: ' OFF ' })).toBe(true)
    for (const v of [undefined, '', 'on', '0']) expect(skipped({ DOCS_BUILD: v })).toBe(false)
  })

  test('bundling a hosted site keeps its directory permissions and plain pages', () => {
    const root = mkdtempSync(join(tmpdir(), 'rchat-app-docs-'))
    try {
      const site = join(root, 'docs/dist')
      const out = join(root, 'apps/web/out')
      const target = join(out, 'docs')
      mkdirSync(site, { recursive: true })
      mkdirSync(target, { recursive: true })
      chmodSync(site, 0o755)
      writeFileSync(join(target, 'old.html'), 'old')
      expect(() => bundleDocs(['--built'], {}, root)).toThrow('no built site')
      expect(readFileSync(join(target, 'old.html'), 'utf8')).toBe('old')
      writeFileSync(join(site, 'index.html'), 'docs')
      writeFileSync(join(site, 'index.html.gz'), 'gzip')
      writeFileSync(join(site, 'index.html.br'), 'brotli')
      expect(bundleDocs(['--built'], {}, root)).toBe('bundled')
      expect(readdirSync(out)).toEqual(['docs'])
      expect(readdirSync(target)).toEqual(['index.html'])
      expect(readFileSync(join(target, 'index.html'), 'utf8')).toBe('docs')
      expect(statSync(target).mode & 0o777).toBe(statSync(site).mode & 0o777)
    } finally {
      rmSync(root, { recursive: true, force: true })
    }
  })

  test('a linked docs build stays readable after the build directory goes away', () => {
    const root = mkdtempSync(join(tmpdir(), 'rchat-linked-docs-'))
    try {
      const build = join(root, 'build')
      const out = join(root, 'apps/web/out')
      mkdirSync(build)
      mkdirSync(join(root, 'docs'))
      mkdirSync(out, { recursive: true })
      writeFileSync(join(build, 'index.html'), 'docs')
      writeFileSync(join(build, 'index.html.gz'), 'compressed')
      symlinkSync(build, join(root, 'docs/dist'), 'junction')
      expect(bundleDocs(['--built'], {}, root)).toBe('bundled')
      rmSync(build, { recursive: true })
      expect(lstatSync(join(out, 'docs')).isDirectory()).toBe(true)
      expect(readFileSync(join(out, 'docs/index.html'), 'utf8')).toBe('docs')
      expect(readdirSync(join(out, 'docs'))).toEqual(['index.html'])
      expect(bundleDocs([], { DOCS_BUILD: 'off' }, root)).toBe('skipped')
      expect(existsSync(join(out, 'docs'))).toBe(false)
    } finally {
      rmSync(root, { recursive: true, force: true })
    }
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
    expect(BUILDS.tauri.command).toContain('bun run build:desktop && bun scripts/bundle_docs.ts')
    expect(BUILDS.tauri.env).toContain('DOCS_BUILD')
    const recipes = read('jfiles/src/build.just')
    for (const recipe of ['build-static api_url', 'build-client']) {
      const build = recipes.slice(recipes.indexOf(`${recipe}:`)).split('\n\n')[0]
      expect(build).toContain('bun scripts/bundle_docs.ts')
      expect(build).toContain('--env DOCS_BUILD')
      expect(build).toContain('--out apps/web/out --')
    }
  })
})
