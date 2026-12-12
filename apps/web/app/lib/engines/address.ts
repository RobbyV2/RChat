import { safeKey } from '../packages/value'
import { validSha256 } from '../sha256'

const reserved = new Set(['core', 'rchat', 'admin', 'apps', 'engine', 'engines'])
export const engineId = (id: string) =>
  /^[a-z][a-z0-9-]{1,23}$/.test(id) && safeKey(id) && !reserved.has(id)

export const enginePath = (path: string) =>
  /^[A-Za-z0-9._-]{1,64}(?:\/[A-Za-z0-9._-]{1,64}){0,5}$/.test(path) &&
  path.split('/').every(part => part !== '.' && part !== '..' && safeKey(part))

// The account supplies its own API root. An index supplies relative names only.
export function engineUrl(root: string, id: string, hash: string, path: string) {
  const base = new URL(root)
  if (
    !['http:', 'https:'].includes(base.protocol) ||
    base.username ||
    base.password ||
    base.search ||
    base.hash ||
    !engineId(id) ||
    !validSha256(hash) ||
    !enginePath(path)
  )
    throw new TypeError('Invalid editor package address')
  base.pathname = `${base.pathname.replace(/\/+$/, '')}/v1/apps/engines/${id}/${hash}/${path}`
  return base.href
}
