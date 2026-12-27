// Puts the docs site into the web app's static build (apps/web/out/docs), which the client-only
// web build and the desktop and mobile apps serve. Builds the site first unless DOCS_BUILD is off
// or `--built` reuses docs/dist. Compressed copies stay out: the apps carry the plain files.

import { spawnSync } from 'node:child_process'
import { cpSync, existsSync, mkdtempSync, renameSync, rmSync } from 'node:fs'
import { join } from 'node:path'
import { bundled } from '../docs/scripts/finish'

const root = join(import.meta.dir, '..')

export const skipped = (env: Record<string, string | undefined>) =>
  env.DOCS_BUILD?.trim().toLowerCase() === 'off'

export function bundleDocs(
  args = process.argv.slice(2),
  env: Record<string, string | undefined> = process.env,
  rootDir = root
) {
  const out = join(rootDir, 'apps/web/out')
  const site = join(rootDir, 'docs/dist')
  const target = join(out, 'docs')
  if (skipped(env)) {
    rmSync(target, { recursive: true, force: true })
    return 'skipped'
  }
  if (!existsSync(out)) throw new Error('apps/web/out is missing: build the static app first')
  const scratch = mkdtempSync(join(out, '.docs-'))
  const stage = join(scratch, 'site')
  try {
    if (args.includes('--built')) {
      if (!existsSync(join(site, 'index.html'))) throw new Error('docs/dist holds no built site')
      // docs/dist can point at a disposable build directory outside the checkout.
      cpSync(site, stage, { recursive: true, dereference: true, filter: bundled })
    } else {
      const built = spawnSync('bun', ['run', 'build:docs'], {
        cwd: rootDir,
        stdio: 'inherit',
        env: { ...env, PUBLIC_URL: '', RCHAT_BUNDLED_DOCS_DIR: stage },
      })
      if (built.status !== 0 || !existsSync(join(stage, 'index.html')))
        throw new Error('bun run build:docs failed')
    }
    rmSync(target, { recursive: true, force: true })
    renameSync(stage, target)
    return 'bundled'
  } finally {
    rmSync(scratch, { recursive: true, force: true })
  }
}

if (import.meta.main) console.log(`Docs ${bundleDocs()}.`)
