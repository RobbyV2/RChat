import { createHash } from 'node:crypto'
import { mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

export const routes = ['/', '/login/'] as const

type Manifest = {
  v: 1
  build: string
  routes: string[]
  files: string[]
}

function statSafe(path: string) {
  try {
    return statSync(path)
  } catch {
    return null
  }
}

function filesUnder(root: string, prefix: string, skip: Set<string>) {
  if (!statSafe(root)?.isDirectory()) return []
  const files: string[] = []
  const visit = (dir: string) => {
    for (const name of readdirSync(dir).sort()) {
      // Dotfiles are deployment metadata (for example `.nojekyll` and
      // `.gitignore`) rather than browser assets. Some hosts return an error
      // for them, which would make the service worker install fail while
      // caching the shell.
      if (name.startsWith('.')) continue
      const path = join(dir, name)
      const stat = statSafe(path)
      if (!stat) continue
      if (stat.isDirectory()) visit(path)
      else if (stat.isFile()) {
        // The CLI omits source maps and precompressed copies. Requiring any
        // one of them would prevent the entire offline shell from installing.
        if (/\.(?:map|br|gz|d\.ts)$/.test(name)) continue
        const relativePath = relative(root, path).split('\\').join('/')
        const url = prefix + relativePath
        // The speech worker stores its runtime only after the user enables transcription.
        if (!skip.has(url) && !url.startsWith('/transcription/')) files.push(url)
      }
    }
  }
  visit(root)
  return files
}

export function manifestFor(
  root: string,
  out: string | null = process.env.STATIC_EXPORT === 'true' ? join(root, 'out') : null
): Manifest {
  const nextStatic = join(root, '.next', 'static')
  const publicRoot = join(root, 'public')
  const files = new Set<string>([
    ...filesUnder(nextStatic, '/_next/static/', new Set()),
    ...filesUnder(publicRoot, '/', new Set(['/sw-manifest.js', '/sw-manifest.json'])),
  ])
  if (out && statSafe(out)?.isDirectory()) {
    for (const path of filesUnder(out, '/', new Set(['/sw-manifest.js', '/sw-manifest.json'])))
      files.add(path)
  }
  const ordered = [...files].sort()
  const hash = createHash('sha256')
  for (const path of ordered) {
    hash.update(path)
    let local: string
    if (path.startsWith('/_next/static/'))
      local = join(nextStatic, path.slice('/_next/static/'.length))
    else if (out && statSafe(join(out, path.slice(1)))) local = join(out, path.slice(1))
    else local = join(publicRoot, path.slice(1))
    const bytes = readFileSync(local)
    hash.update(String(bytes.byteLength))
    hash.update(bytes)
  }
  return { v: 1, build: hash.digest('hex').slice(0, 32), routes: [...routes], files: ordered }
}

function writeManifest(root: string, manifest: Manifest) {
  const js =
    '/* global self */\nself.__RCHAT_SHELL_MANIFEST=' +
    JSON.stringify(manifest.routes) +
    ';self.__RCHAT_SHELL_FILES=' +
    JSON.stringify(manifest.files) +
    ';self.__RCHAT_SHELL_BUILD=' +
    JSON.stringify(manifest.build) +
    ';\n'
  const publicRoot = join(root, 'public')
  mkdirSync(publicRoot, { recursive: true })
  writeFileSync(join(publicRoot, 'sw-manifest.js'), js)
  writeFileSync(join(publicRoot, 'sw-manifest.json'), JSON.stringify(manifest) + '\n')
  const out = join(root, 'out')
  if (process.env.STATIC_EXPORT === 'true' && statSafe(out)?.isDirectory()) {
    writeFileSync(join(out, 'sw-manifest.js'), js)
    writeFileSync(join(out, 'sw-manifest.json'), JSON.stringify(manifest) + '\n')
  }
  return manifest
}

if (import.meta.main) {
  const root = resolve(fileURLToPath(new URL('.', import.meta.url)), '..')
  const manifest = writeManifest(root, manifestFor(root))
  console.log('Wrote ' + manifest.files.length + ' shell files for build ' + manifest.build)
}
