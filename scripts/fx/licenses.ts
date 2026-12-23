// Build input for the credits dialog. Read the installed web runtime manifests
// as data only. Package entry points, scripts and registries are never invoked.
import { existsSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { jsonObject, jsonOr } from '../../apps/web/app/lib/schema'

const web = fileURLToPath(new URL('../../apps/web/', import.meta.url))
const namePattern = /^(?:@[a-z0-9_-][a-z0-9_.-]*\/)?[a-z0-9_-][a-z0-9_.-]*$/i

function manifest(path: string) {
  if (statSync(path).size > 1024 * 1024) throw new Error('Oversized package manifest')
  const data = jsonOr(readFileSync(path, 'utf8'), jsonObject, null)
  if (!data) throw new Error('Unreadable package manifest')
  return data
}

export function runtimeCredits(
  dependencies: unknown,
  read: (id: string) => Record<string, unknown>
) {
  const parsed = jsonObject.parse(dependencies)
  if (!parsed.ok) throw new Error('Missing web dependencies')
  return Object.keys(parsed.value)
    .sort()
    .map(name => {
      if (!namePattern.test(name) || name.length > 214 || name.startsWith('@rchat/'))
        throw new Error('Invalid project name')
      const pkg = read(name)
      const { license } = pkg
      if (
        pkg.name !== name ||
        typeof license !== 'string' ||
        !/^[a-z0-9().+ -]{1,200}$/i.test(license) ||
        !license.trim()
      )
        throw new Error(`Missing or invalid license for ${name}`)
      return { name, license: license.trim() }
    })
}

export function webCredits() {
  const dependencies = manifest(join(web, 'package.json')).dependencies
  if (!dependencies || typeof dependencies !== 'object' || Array.isArray(dependencies)) {
    throw new Error('Missing web dependencies')
  }
  const publicDependencies = Object.fromEntries(
    Object.entries(dependencies).filter(([name]) => !name.startsWith('@rchat/'))
  )
  return runtimeCredits(publicDependencies, name => {
    const path = join('node_modules', name, 'package.json')
    const file = join(web, path)
    return manifest(existsSync(file) ? file : join(web, '../..', path))
  })
}

if (import.meta.main) process.stdout.write(JSON.stringify(webCredits(), null, 2) + '\n')
