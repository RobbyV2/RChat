import { describe, expect, test } from 'bun:test'
import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'

const root = join(import.meta.dir, '..')
const api = join(root, 'apps/server/src/api')

interface Table {
  v: number
  default: Record<string, string>
  costs: Record<string, { accounts: boolean; guests: boolean; cost: number }>
  routes: Record<string, string[]>
  exempt: Record<string, string[]>
}

const table = JSON.parse(readFileSync(join(root, 'assets/trust_classes.json'), 'utf8')) as Table
const openapi = JSON.parse(readFileSync(join(root, 'assets/openapi.json'), 'utf8')) as {
  paths: Record<string, Record<string, unknown>>
}

const METHODS = ['get', 'post', 'put', 'patch', 'delete']

const rustFiles = (dir: string): string[] =>
  readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const path = join(dir, entry.name)
    if (entry.name === 'tests' || entry.name === 'tests.rs') return []
    if (entry.isDirectory() || (entry.isSymbolicLink() && statSync(path).isDirectory()))
      return rustFiles(path)
    return entry.name.endsWith('.rs') ? [path] : []
  })

// The call that starts at `text`, up to its closing parenthesis.
const call = (text: string) => {
  let depth = 1
  for (let i = 0; i < text.length; i++) {
    if (text[i] === '(') depth++
    if (text[i] === ')' && --depth === 0) return text.slice(0, i)
  }
  return text
}

// Include routers mounted by federation and infrastructure. Their other
// endpoints use separate protocols outside the versioned API.
const sources = () => {
  const paths = new Set(rustFiles(api))
  const registry = readFileSync(join(api, 'openapi.rs'), 'utf8')
  for (const [, file] of registry.matchAll(/"\/api\/v1",\s*include_str!\("([^"]+\.rs)"\)/g))
    paths.add(join(api, file))
  return paths
}

// Every `.route("path", method(...))` under the API sources, as `METHOD path`.
const scanned = () => {
  const found = new Set<string>()
  for (const file of sources()) {
    const code = readFileSync(file, 'utf8')
      .replace(/#\[cfg\(test\)]\s*mod \w+;/g, '')
      .split('#[cfg(test)]')[0]
    for (const chunk of code.split('.route(').slice(1)) {
      const body = call(chunk)
      const path = /^\s*"([^"]+)"/.exec(body)?.[1]
      if (path === undefined) continue
      for (const method of METHODS)
        if (new RegExp(String.raw`(^|[^A-Za-z0-9_])${method}\(`).test(body))
          found.add(`${method.toUpperCase()} ${path}`)
    }
  }
  return found
}

// Every operation of the full OpenAPI document under the API root, as `METHOD path`.
const documented = () => {
  const found = new Set<string>()
  for (const [path, item] of Object.entries(openapi.paths)) {
    if (!path.startsWith('/api/v1/')) continue
    for (const method of Object.keys(item))
      if (METHODS.includes(method))
        found.add(`${method.toUpperCase()} ${path.slice('/api/v1'.length)}`)
  }
  return found
}

const listed = [...Object.values(table.routes), ...Object.values(table.exempt)].flat()

describe('trust classes', () => {
  test('the default costs are the nine classes', () => {
    expect(table.v).toBe(1)
    expect(table.default).toEqual({ GET: 'read', HEAD: 'read', other: 'write' })
    const costs = Object.fromEntries(Object.entries(table.costs).map(([k, v]) => [k, v.cost]))
    expect(costs).toEqual({
      read: 1,
      write: 2,
      create: 20,
      search: 5,
      upload: 10,
      media: 2,
      realtime: 5,
      signin: 1,
      bulk: 1,
    })
    for (const rate of Object.values(table.costs))
      expect([rate.accounts, rate.guests]).toEqual([true, true])
  })

  test('workspace operations use the server classes including read-only POST queries', () => {
    expect(table.routes.read).toEqual(['POST /apps/{app}/query'])
    expect(table.routes.write ?? []).toEqual([])
    expect(table.routes.create).toContain('POST /servers/{name}/apps')
    expect(table.routes.create).toContain('POST /dms/{dm}/apps')
    expect(table.routes.upload).toContain('POST /apps/{app}/sheets/{book}/import')
    for (const [kind, rows] of Object.entries(table.routes))
      for (const line of rows) {
        const method = line.split(' ')[0]
        expect(kind).not.toBe(table.default[method] ?? table.default.other)
      }
  })

  test('every listed route is a route in the sources', () => {
    const routes = scanned()
    expect(routes.size).toBeGreaterThan(300)
    expect(listed.filter(line => !routes.has(line))).toEqual([])
    expect(new Set(listed).size).toBe(listed.length)
  })

  test('every listed route is in the API document, but the two it leaves out', () => {
    const operations = documented()
    expect(listed.filter(line => !operations.has(line)).sort()).toEqual([
      'GET /internal/bridge/link',
      'GET /openapi.json',
    ])
  })

  test('the sources and the API document name the same routes', () => {
    // Routes the sources mount outside the API root, which the gate never sees.
    const outside = ['/v2/', '/_rchat/', '/.well-known/', '/brand/', '/oauth/']
    const operations = documented()
    const missing = [...scanned()].filter(
      line =>
        !operations.has(line) &&
        !['GET /internal/bridge/link', 'GET /openapi.json'].includes(line) &&
        !outside.some(prefix => line.split(' ')[1].startsWith(prefix))
    )
    expect(missing).toEqual([])
  })

  test('only these routes need no token', () => {
    expect(table.exempt).toEqual({
      bootstrap: [
        'GET /auth/words/{username}',
        'GET /brand',
        'GET /health',
        'GET /instance',
        'GET /network/self',
        'POST /pow/challenge',
        'POST /pow/pass',
        'GET /pow/status',
        'POST /pow/token',
        'GET /ready',
        'GET /settings',
      ],
      docs: ['GET /openapi.json'],
      image: [
        'GET /applications/{id}/icon',
        'GET /avatars/{file}',
        'GET /avatars/{id}/{size}',
        'GET /avatars/{id}/{size}/animated',
      ],
      navigation: [
        'GET /auth/oidc/{provider}/callback',
        'GET /auth/oidc/{provider}/start',
        'GET /widgets/{id}/framing',
      ],
      other_service: [
        'POST /auth/oidc/{provider}/backchannel_logout',
        'GET /internal/bridge/link',
        'POST /p2p/hooks/{id}/{token}',
        'GET /webhooks/{id}/{token}',
        'POST /webhooks/{id}/{token}',
        'DELETE /webhooks/{id}/{token}/messages/{message_id}',
        'PATCH /webhooks/{id}/{token}/messages/{message_id}',
      ],
      socket: ['GET /move/relay', 'GET /p2p/pipe', 'GET /relay/stream', 'GET /sfu/ws'],
    })
  })

  test('sign-up spends a whole sign-in token and relay tickets and chat pay as realtime', () => {
    expect(table.routes.signin_all).toEqual(['POST /auth/register'])
    expect(table.routes.realtime).toEqual(['POST /relay/ticket', 'GET /ws', 'GET /ws/g/{key}'])
    expect(table.routes.signin).toContain('POST /auth/login')
    expect(table.routes.create).toContain('POST /servers')
    expect(table.routes.media).toContain('GET /media/{id}')
  })
})
