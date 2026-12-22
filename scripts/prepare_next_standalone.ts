import { cpSync, existsSync, mkdirSync } from 'node:fs'
import { dirname, join } from 'node:path'

// Next's standalone output contains the server bundle but deliberately leaves
// `.next/static` and `public` beside it. The RChat server proxies all frontend
// requests to that standalone process, so keep the deployable tree complete.
const root = dirname(import.meta.dir)
const web = join(root, 'apps', 'web')
const standalone = join(web, '.next', 'standalone', 'apps', 'web')
const staticSource = join(web, '.next', 'static')
const staticTarget = join(standalone, '.next', 'static')
const publicSource = join(web, 'public')
const publicTarget = join(standalone, 'public')

if (!existsSync(staticSource)) throw new Error(`Next static output is missing: ${staticSource}`)
if (!existsSync(standalone)) throw new Error(`Next standalone output is missing: ${standalone}`)

mkdirSync(join(standalone, '.next'), { recursive: true })
cpSync(staticSource, staticTarget, { recursive: true, force: true })
cpSync(publicSource, publicTarget, { recursive: true, force: true })
console.log(`Prepared standalone frontend at ${standalone}`)
