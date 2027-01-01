import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from 'bun:test'
import { manifestFor } from '../../../scripts/sw_manifest'

function fixture() {
  const root = mkdtempSync(join(process.env.HOME ?? '.', '.build-rchat-sw-'))
  mkdirSync(join(root, '.next', 'static', 'chunks'), { recursive: true })
  mkdirSync(join(root, 'public', 'icons'), { recursive: true })
  mkdirSync(join(root, 'public', 'wasm'), { recursive: true })
  writeFileSync(join(root, 'public', 'wasm', 'rules.d.ts'), 'declarations')
  writeFileSync(join(root, 'public', 'wasm', 'rules.js'), 'runtime')
  writeFileSync(join(root, 'public', 'wasm', 'rules_js.js'), 'fallback')
  mkdirSync(join(root, 'public', 'transcription'), { recursive: true })
  writeFileSync(join(root, 'public', 'transcription', 'ort.wasm'), 'opt-in')
  writeFileSync(join(root, '.next', 'static', 'chunks', 'app.js'), 'one')
  writeFileSync(join(root, '.next', 'static', 'chunks', 'app.js.map'), 'map')
  writeFileSync(join(root, 'public', 'sw.js.gz'), 'compressed')
  writeFileSync(join(root, 'public', '.nojekyll'), 'metadata')
  writeFileSync(join(root, '.next', 'static', 'chunks', '.gitignore'), 'metadata')
  writeFileSync(join(root, 'public', 'icons', 'icon.png'), 'icon')
  writeFileSync(join(root, 'public', 'sw.js'), 'worker')
  mkdirSync(join(root, 'out', 'login'), { recursive: true })
  mkdirSync(join(root, 'out', '_next', 'static'), { recursive: true })
  writeFileSync(join(root, 'out', 'index.html'), 'home')
  writeFileSync(join(root, 'out', 'index.html.br'), 'compressed')
  writeFileSync(join(root, 'out', 'login', 'index.html'), 'login')
  writeFileSync(join(root, 'out', '_next', 'static', 'route.txt'), 'route')
  writeFileSync(join(root, '.next', 'static', 'route.txt'), 'route')
  return root
}

test('the shell manifest includes built static files and changes with file content', () => {
  const root = fixture()
  try {
    const first = manifestFor(root, join(root, 'out'))
    expect(manifestFor(root).files).not.toContain('/index.html')
    expect(first.routes).toEqual(['/', '/login/'])
    expect(first.files).toContain('/_next/static/chunks/app.js')
    expect(first.files).toContain('/icons/icon.png')
    expect(first.files).not.toContain('/wasm/rules.d.ts')
    expect(first.files).toContain('/wasm/rules.js')
    expect(first.files).toContain('/wasm/rules_js.js')
    expect(first.files).not.toContain('/transcription/ort.wasm')
    expect(first.files).toContain('/index.html')
    expect(first.files).toContain('/login/index.html')
    expect(first.files).toContain('/_next/static/route.txt')
    expect(first.files).not.toContain('/.nojekyll')
    expect(first.files).not.toContain('/_next/static/chunks/.gitignore')
    expect(first.files).not.toContain('/_next/static/chunks/app.js.map')
    expect(first.files).not.toContain('/sw.js.gz')
    expect(first.files).not.toContain('/index.html.br')
    writeFileSync(join(root, '.next', 'static', 'chunks', 'app.js'), 'two')
    expect(manifestFor(root, join(root, 'out')).build).not.toBe(first.build)
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
}, 60_000)
