import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import table from '../deploy/routes.json'
import { routesForDeploy } from './deploy_routes.mjs'

const read = (path: string) => readFileSync(join(import.meta.dir, '..', path), 'utf8')

type Location = { kind: string; path: string; body: string }
type Route = { upstream: string | null; limit: string | null }

// The locations of the edge server block (`listen 80`), in file order.
const locations = (conf: string): Location[] => {
  const start = conf.indexOf('listen 80;')
  const block = conf.slice(start, conf.indexOf('\n    server {', start))
  return [...block.matchAll(/location\s+(=|\^~|~\*|~)?\s*(\S+)\s*\{([^}]*)\}/g)].map(m => ({
    kind: m[1] ?? '',
    path: m[2],
    body: m[3],
  }))
}

// nginx's choice: an exact match, else the longest prefix, which wins outright with ^~; else the
// first matching regex in file order; else that longest prefix.
const pick = (locs: Location[], path: string): Location | null => {
  const exact = locs.find(l => l.kind === '=' && l.path === path)
  if (exact) return exact
  const prefix = locs
    .filter(l => (l.kind === '' || l.kind === '^~') && path.startsWith(l.path))
    .sort((a, b) => b.path.length - a.path.length)[0]
  if (prefix?.kind === '^~') return prefix
  const regex = locs.find(
    l =>
      (l.kind === '~' || l.kind === '~*') &&
      new RegExp(l.path, l.kind === '~*' ? 'i' : '').test(path)
  )
  return regex ?? prefix ?? null
}

const route = (loc: Location | null): Route => ({
  upstream: loc?.body.match(/proxy_pass http:\/\/(\w+)/)?.[1] ?? null,
  limit: loc?.body.match(/limit_req zone=(\w+)/)?.[1] ?? null,
})

// Whether a location answers 404 itself and passes nothing on.
const refused = (loc: Location | null) => /^\s*return 404;\s*$/m.test(loc?.body ?? '')

// One request path each location answers, without the API prefix.
const sample = (loc: Location) => {
  const path = loc.path
    .replace(/^\^/, '')
    .replace(/\$$/, '')
    .replace('(/v1)?', '')
    .replace('[^/]+', 'x')
    .replace('[a-f0-9]+', 'abc')
  const whole = loc.kind === '=' || loc.path.endsWith('$')
  return whole ? path : `${path}${path.endsWith('/') ? 'x' : '/x'}`
}

const API_PATHS = [
  '/ws',
  '/media',
  '/media/abc',
  '/auth/login',
  '/auth/register',
  '/me/password',
  '/me',
  '/servers',
  '/servers/club/guest_access',
  '/servers/club/join',
  '/servers/club/members',
  '/invites/club',
  '/invite_codes/k7m2p9xq4tzr',
  '/search',
  '/server_search',
  '/webhooks/1/token',
  '/health',
]

describe('deploy routing of both API prefixes', () => {
  const nginx = locations(read('deploy/nginx.conf'))

  test('all public route examples follow the route table', () => {
    const files = routesForDeploy(table, read('deploy/nginx.conf'))
    for (const [name, body] of Object.entries(files)) {
      const got = read(`deploy/${name}`)
      if (name.endsWith('.json')) expect(JSON.parse(got)).toEqual(JSON.parse(body))
      else expect(got).toBe(body)
    }
  })

  test('private paths have no upstream and group sockets use gateways', () => {
    for (const path of ['/_rchat/metrics', '/_rchat/drain', '/api/internal', '/api/v1/internal']) {
      expect(refused(pick(nginx, path))).toBe(true)
      expect(route(pick(nginx, path)).upstream).toBeNull()
    }
    for (const prefix of ['/api', '/api/v1']) {
      expect(route(pick(nginx, `${prefix}/ws/g/townhall`)).upstream).toBe('gateway')
      for (const path of ['/move/relay', '/sfu/ws']) {
        const location = pick(nginx, prefix + path)
        expect(route(location).upstream).toBe('api')
        expect(location?.body).toContain('proxy_read_timeout 1h')
      }
      for (const suffix of ['where', 'device-pins', 'ipfs', 'ipfs/123/open', 'ipfs/123/filecoin'])
        expect(route(pick(nginx, `${prefix}/media/abc/${suffix}`)).upstream).toBe('media')
      for (const path of [
        '/storage/offer',
        '/mesh/devices',
        '/mesh/settings',
        '/mesh/uplink',
        '/net/waku/nodes',
        '/net/waku/mesh',
        '/admin/domains/1/check',
        '/admin/placement/groups',
      ])
        expect(route(pick(nginx, prefix + path)).upstream).toBe('api')
      for (const path of ['/auth/handoff/pair', '/auth/handoff', '/auth/handoff/exchange'])
        expect(route(pick(nginx, prefix + path))).toEqual({ upstream: 'api', limit: 'strict' })
      expect(route(pick(nginx, `${prefix}/remote/chat.example/media`))).toEqual({
        upstream: 'api',
        limit: 'strict',
      })
      expect(route(pick(nginx, `${prefix}/ws/ghost`)).upstream).toBe('api')
      expect(route(pick(nginx, `${prefix}/media_stats`)).upstream).toBe('api')
      expect(route(pick(nginx, `${prefix}/widgets/abcdef/guest-access`)).limit).toBe('strict')
    }
  })

  test('nginx sends /api/v1/<x> to the same upstream and limit as /api/<x>', () => {
    const tails = new Set(API_PATHS)
    for (const loc of nginx) {
      const tail = sample(loc).match(/^\/api(?:\/v1)?(\/.*)$/)?.[1]
      if (tail) tails.add(tail)
    }
    for (const tail of tails) {
      const latest = route(pick(nginx, `/api${tail}`))
      expect({ tail, route: route(pick(nginx, `/api/v1${tail}`)) }).toEqual({ tail, route: latest })
      if (refused(pick(nginx, `/api${tail}`))) continue
      expect({ tail, upstream: latest.upstream }).not.toEqual({ tail, upstream: null })
    }
  })

  test('nginx never forwards the paths of the bridge process', () => {
    for (const path of [
      '/api/internal/bridge/link',
      '/api/v1/internal/bridge/link',
      '/api/internal/',
      '/api/v1/internal/anything/else',
    ]) {
      const loc = pick(nginx, path)
      expect({ path, refused: refused(loc), upstream: route(loc).upstream }).toEqual({
        path,
        refused: true,
        upstream: null,
      })
    }
    for (const prefix of ['/api', '/api/v1'])
      expect(route(pick(nginx, `${prefix}/p2p/pipe`))).toEqual({ upstream: 'api', limit: null })
  })

  test('nginx keeps each role and limit', () => {
    const at = (path: string) => route(pick(nginx, path))
    for (const prefix of ['/api', '/api/v1']) {
      expect(at(`${prefix}/ws`)).toEqual({ upstream: 'gateway', limit: null })
      expect(at(`${prefix}/media`)).toEqual({ upstream: 'media', limit: 'strict' })
      expect(at(`${prefix}/media/abc`)).toEqual({ upstream: 'media', limit: null })
      expect(at(`${prefix}/auth/login`)).toEqual({ upstream: 'api', limit: 'strict' })
      expect(at(`${prefix}/me/password`)).toEqual({ upstream: 'api', limit: 'strict' })
      expect(at(`${prefix}/servers/a/guest_access`)).toEqual({ upstream: 'api', limit: 'strict' })
      expect(at(`${prefix}/servers/a/join`)).toEqual({ upstream: 'api', limit: 'joins' })
      expect(at(`${prefix}/invites/a`)).toEqual({ upstream: 'api', limit: 'invites' })
      expect(at(`${prefix}/invite_codes/a`)).toEqual({ upstream: 'api', limit: 'invites' })
      expect(at(`${prefix}/search`)).toEqual({ upstream: 'search', limit: null })
      expect(at(`${prefix}/server_search`)).toEqual({ upstream: 'search', limit: null })
      expect(at(`${prefix}/me`)).toEqual({ upstream: 'api', limit: null })
    }
    expect(at('/')).toEqual({ upstream: 'web', limit: null })
  })

  test('every Kubernetes ingress path under /api has an /api/v1 twin with the same backend', () => {
    type Path = { path: string; pathType: string; backend: unknown }
    type Ingress = {
      kind: string
      metadata: { name: string }
      spec: { rules: { http: { paths: Path[] } }[] }
    }
    const docs = [Bun.YAML.parse(read('deploy/k8s/ingress.yaml')) as Ingress | Ingress[]].flat()
    let twins = 0
    for (const doc of docs.filter(d => d.kind === 'Ingress')) {
      const paths = doc.spec.rules.flatMap(r => r.http.paths)
      for (const p of paths.filter(
        p => p.path.startsWith('/api/') && !p.path.startsWith('/api/v1/')
      )) {
        const twin = paths.find(q => q.path === p.path.replace('/api/', '/api/v1/'))
        expect({
          ingress: doc.metadata.name,
          path: p.path,
          twin: twin && { ...twin, path: p.path },
        }).toEqual({
          ingress: doc.metadata.name,
          path: p.path,
          twin: p,
        })
        twins++
      }
      for (const p of paths.filter(p => p.path.startsWith('/api/v1/')))
        expect(paths.some(q => q.path === p.path.replace('/api/v1/', '/api/'))).toBe(true)
    }
    expect(twins).toBeGreaterThanOrEqual(10)
    const catchAll = docs[0].spec.rules[0].http.paths.find(p => p.path === '/api')
    expect(catchAll?.pathType).toBe('Prefix')
  })
})

describe('one public address', () => {
  type Compose = { services: Record<string, { ports?: string[]; profiles?: string[] }> }
  const compose = (path: string) => (Bun.YAML.parse(read(path)) as Compose).services
  const published = (path: string) =>
    Object.entries(compose(path)).flatMap(([service, s]) =>
      (s.ports ?? []).map(port => ({ service, port }))
    )

  // The paths a server answers itself outside /api.
  const discovery = [
    ...read('apps/server/src/api/instance.rs').matchAll(/\.route\(\s*"(\/\.well-known\/[^"]+)"/g),
  ].map(m => m[1])
  const wellKnown = discovery.map(path => path.split('/{')[0])
  // What each kind of request is, and the role that answers it.
  const kinds: [string, string][] = [
    ['/api/me', 'api'],
    ['/api/v1/me', 'api'],
    ['/api/ws', 'gateway'],
    ['/api/v1/ws', 'gateway'],
    ['/api/relay/stream', 'relay'],
    ['/api/v1/relay/stream', 'relay'],
    ['/api/v1/relay/ticket', 'api'],
    ['/api/media/abc', 'media'],
    ['/api/instance', 'api'],
    ['/.well-known/rchat-domain/nonce', 'api'],
    ['/.well-known/webfinger', 'api'],
    ['/ap/users/alex/inbox', 'api'],
    ['/apps/', 'web'],
    ['/brand/icon', 'api'],
    ['/fed/rchat.fed.v1.InstanceService/Hello', 'api'],
    ['/oauth/authorize', 'api'],
    ['/oauth/token', 'api'],
    ['/oauth/jwks', 'api'],
    ['/.well-known/openid-configuration', 'api'],
    ['/.well-known/oauth-authorization-server', 'api'],
    ['/scim/v2/Users', 'api'],
    ['/peerjs', 'peerjs'],
    ['/peerjs/peerjs', 'peerjs'],
    ['/peerjs/peerjs/id', 'peerjs'],
    ...wellKnown.map((path): [string, string] => [path, 'api']),
    ['/', 'web'],
    ['/login/', 'web'],
    ['/handoff/', 'web'],
    ['/handoff/return/', 'web'],
  ]

  test('the API role handles every discovery document', () => {
    expect(wellKnown).toEqual(
      expect.arrayContaining([
        '/.well-known/jwks.json',
        '/.well-known/rchat',
        '/.well-known/rchat-card',
        '/.well-known/rchat-domain',
      ])
    )
    for (const route of discovery) {
      const [path, parameter] = route.split('/{')
      expect(table).toContainEqual({ path, match: parameter ? 'Prefix' : 'Exact', role: 'api' })
    }
  })

  test('the single-container example publishes one port', () => {
    expect(published('docker-compose.yml')).toEqual([{ service: 'app', port: '3000:3000' }])
  })

  test('in the scaled compose example only the proxy publishes a port, and the relay behind its switch', () => {
    const ports = published('deploy/compose.scale.yml')
    expect(ports.filter(p => p.service !== 'relay')).toEqual([
      { service: 'nginx', port: '${RCHAT_HTTP_PORT:-8080}:80' },
    ])
    expect(ports.filter(p => p.service === 'relay').map(p => p.port)).toEqual([
      '3478:3478/udp',
      '49160-49415:49160-49415/udp',
    ])
    expect(compose('deploy/compose.scale.yml').relay.profiles).toEqual(['relay'])
    expect(read('deploy/compose.scale.yml')).toContain(
      'RELAY_ENABLED: ${RCHAT_RELAY_ENABLED:-false}'
    )
  })

  test('nginx answers every kind of request by path on one listener', () => {
    const conf = read('deploy/nginx.conf')
    expect(conf.match(/^\s*listen\s/gm)?.length).toBe(1)
    expect(conf.match(/^\s*server\s*\{/gm)?.length).toBe(1)
    expect(conf).not.toMatch(/^\s*server_name\s/m)
    const nginx = locations(conf)
    for (const [path, role] of kinds)
      expect({ path, role: route(pick(nginx, path)).upstream }).toEqual({ path, role })
  })

  test('the Kubernetes ingress keeps its timeouts and request size and limits every zone', () => {
    type Path = { path: string; backend: { service: { name: string } } }
    type Ingress = {
      metadata: { name: string; annotations: Record<string, string> }
      spec: { ingressClassName: string; rules: { http: { paths: Path[] } }[] }
    }
    const docs = [Bun.YAML.parse(read('deploy/k8s/ingress.yaml')) as Ingress | Ingress[]].flat()
    const note = (doc: Ingress, key: string) =>
      doc.metadata.annotations[`nginx.ingress.kubernetes.io/${key}`]
    for (const doc of docs) {
      expect(doc.spec.ingressClassName).toBe('nginx')
      expect(note(doc, 'proxy-body-size')).toBe('26m')
      expect(note(doc, 'proxy-read-timeout')).toBe('3600')
    }
    const limited = new Map(
      docs
        .filter(doc => note(doc, 'limit-rps') === '2')
        .map(doc => [
          doc.metadata.name.replace('rchat-', ''),
          doc.spec.rules.flatMap(r => r.http.paths),
        ])
    )
    expect(note(docs[0], 'limit-rps')).toBeUndefined()
    expect([...limited.keys()].sort()).toEqual(['invites', 'joins', 'strict'])
    const zoneOf = (path: string) =>
      [...limited].find(([, paths]) => paths.some(p => new RegExp(`^${p.path}`).test(path)))?.[0]
    for (const prefix of ['/api', '/api/v1']) {
      expect(zoneOf(`${prefix}/auth/login`)).toBe('strict')
      expect(zoneOf(`${prefix}/me/password`)).toBe('strict')
      expect(zoneOf(`${prefix}/media`)).toBe('strict')
      expect(zoneOf(`${prefix}/remote/chat.example/media`)).toBe('strict')
      expect(zoneOf(`${prefix}/servers/club/guest_access`)).toBe('strict')
      expect(zoneOf(`${prefix}/widgets/abc/guest-access`)).toBe('strict')
      expect(zoneOf(`${prefix}/servers/club/join`)).toBe('joins')
      expect(zoneOf(`${prefix}/invites/club`)).toBe('invites')
      expect(zoneOf(`${prefix}/invite_codes/k7m2p9xq4tzr`)).toBe('invites')
      expect(zoneOf(`${prefix}/media/abc`)).toBeUndefined()
      expect(zoneOf(`${prefix}/me`)).toBeUndefined()
    }
    const media = limited.get('strict')?.find(p => p.path === '/api/media$')
    expect(media?.backend.service.name).toBe('rchat-media')
  })

  test('in the Kubernetes example only the Ingress is public, on one host', () => {
    type Port = { hostPort?: number; protocol?: string }
    type Pod = { hostNetwork?: boolean; containers: { ports?: Port[] }[] }
    type Path = { path: string; backend: { service: { name: string } } }
    type Doc = {
      kind: string
      metadata: { name: string }
      spec?: {
        type?: string
        template?: { spec: Pod }
        rules?: { host?: string; http: { paths: Path[] } }[]
      }
    }
    const docs = (file: string) =>
      [Bun.YAML.parse(read(`deploy/k8s/${file}`)) as Doc | Doc[] | null]
        .flat()
        .filter((d): d is Doc => d !== null)
    const { resources } = Bun.YAML.parse(read('deploy/k8s/kustomization.yaml')) as {
      resources: string[]
    }
    expect(resources).toContain('ingress.yaml')
    expect(resources).not.toContain('relay.yaml')
    const all = resources.flatMap(docs)
    expect(all.length).toBeGreaterThan(10)
    for (const doc of all) {
      const name = `${doc.kind} ${doc.metadata.name}`
      if (doc.kind === 'Service')
        expect({ name, type: doc.spec?.type ?? 'ClusterIP' }).toEqual({ name, type: 'ClusterIP' })
      const pod = doc.spec?.template?.spec
      if (!pod) continue
      expect({ name, hostNetwork: pod.hostNetwork ?? false }).toEqual({ name, hostNetwork: false })
      const hostPorts = pod.containers.flatMap(c => c.ports ?? []).filter(p => p.hostPort)
      expect({ name, hostPorts }).toEqual({ name, hostPorts: [] })
    }

    const rules = all.filter(d => d.kind === 'Ingress').flatMap(d => d.spec?.rules ?? [])
    expect([...new Set(rules.map(r => r.host))]).toEqual(['chat.example.com'])
    const paths = rules.flatMap(r => r.http.paths)
    const backend = (path: string) =>
      paths.find(p => p.path === path)?.backend.service.name.replace('rchat-', '')
    expect(backend('/api')).toBe('api')
    expect(backend('/api/ws')).toBe('gateway')
    expect(backend('/api/v1/relay/stream')).toBe('relay')
    expect(backend('/api/relay/stream')).toBe('relay')
    expect(backend('/api/media')).toBe('media')
    expect(backend('/peerjs')).toBe('peerjs')
    expect(backend('/')).toBe('web')
    for (const path of wellKnown)
      expect({ path, role: backend(path) }).toEqual({ path, role: 'api' })

    // The relay is its own file, added by hand: the only pod on the host network, for UDP.
    const [relay, service] = docs('relay.yaml')
    expect(service.kind).toBe('Service')
    expect(service.metadata.name).toBe('rchat-relay')
    expect(service.spec?.type ?? 'ClusterIP').toBe('ClusterIP')
    const pod = relay.spec?.template?.spec
    expect(pod?.hostNetwork).toBe(true)
    expect(pod?.containers.flatMap(c => c.ports ?? []).map(p => p.protocol)).toEqual(['UDP'])
  })
})
