import { cpSync, existsSync, lstatSync, mkdirSync, unlinkSync } from 'node:fs'
import { dirname, join } from 'node:path'

// Public assets may be links to a disposable build tree. Copy the bytes
// and replace any links left by an earlier run without writing through them.
function copyAssets(source: string, target: string) {
  cpSync(source, target, {
    recursive: true,
    dereference: true,
    filter: (_, destination) => {
      if (lstatSync(destination, { throwIfNoEntry: false })?.isSymbolicLink())
        unlinkSync(destination)
      return true
    },
  })
}

// Next's standalone output contains the server bundle but deliberately leaves
// `.next/static` and `public` beside it. The RChat server proxies all frontend
// requests to that standalone process, so keep the deployable tree complete.
export function prepareStandalone(web: string, exported = process.env.STATIC_EXPORT === 'true') {
  // Static hosts, the desktop and the CLI all serve out/ directly.
  if (exported) return
  const standalone = join(web, '.next', 'standalone', 'apps', 'web')
  const staticSource = join(web, '.next', 'static')
  if (!existsSync(staticSource)) throw new Error(`Next static output is missing: ${staticSource}`)
  if (!existsSync(standalone)) throw new Error(`Next standalone output is missing: ${standalone}`)

  mkdirSync(join(standalone, '.next'), { recursive: true })
  copyAssets(staticSource, join(standalone, '.next', 'static'))
  copyAssets(join(web, 'public'), join(standalone, 'public'))
  return standalone
}

if (import.meta.main) {
  const standalone = prepareStandalone(join(dirname(import.meta.dir), 'apps', 'web'))
  if (standalone) console.log(`Prepared standalone frontend at ${standalone}`)
}
