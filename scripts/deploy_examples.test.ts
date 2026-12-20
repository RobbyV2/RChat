import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import routes from '../deploy/routes.json'
import '../deploy/captcha/server.test'

const read = (file: string) => readFileSync(join(import.meta.dir, '..', 'deploy', file), 'utf8')
const registry = read('../.env.local.example')
const parse = (file: string) => Bun.YAML.parse(read(file))
const clients = [
  ...routes
    .filter(r => r.role !== 'deny' && r.role !== 'web' && r.match !== 'Regex')
    .flatMap(r =>
      r.path.startsWith('/api/') ? [r.path, r.path.replace('/api/', '/api/v1/')] : [r.path]
    ),
  '/api/v1/health',
  '/api/v1/ready',
  '/api/media/image',
  '/api/v1/media/file',
  '/api/v1/webhooks/service/key',
  '/.well-known/openid-configuration',
  '/.well-known/assetlinks.json',
  '/peerjs/key',
  '/scim/v2/Users',
  '/widget.js',
  '/widget/',
  '/sw.js',
  '/manifest.webmanifest',
  '/_next/static/page.js',
  '/wasm/library.wasm',
  '/pow/rchat_pow.wasm',
  '/oauth/register',
  '/proxy-auth/check',
].filter(path => path !== '/scim')
const privatePaths = [
  '/_rchat',
  '/_rchat/drain',
  '/_rchat/metrics',
  '/api/internal',
  '/api/v1/internal/bridge/link',
]
const pages = [
  '/',
  '/login/',
  '/s/community/',
  '/forward-auth',
  '/apian',
  '/widget.js.html',
  '/wasm-pages',
  '/oauth2',
]

function checkRoutes(allowed: string, denied: string) {
  const direct = new RegExp(allowed),
    closed = new RegExp(denied)
  for (const path of clients) {
    expect(direct.test(path), path).toBe(true)
    expect(closed.test(path), path).toBe(false)
  }
  for (const path of pages) expect(direct.test(path), path).toBe(false)
  for (const path of privatePaths) expect(closed.test(path), path).toBe(true)
}

for (const gate of ['anubis', 'captcha']) {
  test(gate + ' keeps the backend private and trusts only its edge', () => {
    const config = parse(gate + '/compose.yml') as {
      services: Record<
        string,
        {
          ports?: string[]
          environment: Record<string, string>
          networks?: { default: { ipv4_address: string } }
        }
      >
    }
    const { rchat, nginx } = config.services
    expect(rchat.ports).toBeUndefined()
    expect(config.services[gate].ports).toBeUndefined()
    expect(rchat.environment.TRUSTED_PROXIES).toBe(nginx.networks!.default.ipv4_address)
    expect(rchat.environment.CLIENT_IP_HEADER).toBe('x-real-ip')
    expect(rchat.environment.FEATURE_POW_PAGES).toBe('off')
    for (const name of Object.keys(rchat.environment))
      expect(registry).toMatch(new RegExp('^((# )?)' + name + '=', 'm'))
    expect(read(gate + '/README.md')).toContain('Network check')
  })
  test(gate + ' challenges pages only, with private server paths denied first', () => {
    const nginx = read(gate + '/nginx.conf')
    const locations = [...nginx.matchAll(/location ~ (\S+) \{([^}]*)\}/g)]
    expect(locations[0][2]).toContain('return 404;')
    expect(locations[1][2]).toContain('auth_request off;')
    expect(locations[1][2]).toContain('proxy_pass http://rchat:3000;')
    checkRoutes(locations[1][1], locations[0][1])
    const caddy = read(gate + '/Caddyfile')
    const rule = (name: string) => caddy.match(new RegExp('@' + name + ' path_regexp (\\S+)'))![1]
    checkRoutes(rule('clients'), rule('private'))
    expect(caddy).toContain('respond @private 404')
    expect(caddy.indexOf('handle @clients')).toBeLessThan(caddy.indexOf('forward_auth '))
    expect(caddy).toContain('route {')
    expect(caddy).toContain('Caddy 2.11.2')
    expect(caddy).not.toMatch(/lb_health_uri|flush_interval/)
    const check = gate === 'anubis' ? '/.within.website/x/cmd/anubis/api/check' : '/check'
    expect(nginx).toContain('auth_request ' + check + ';')
    expect(caddy).toContain('uri ' + check)
  })
}

test('Anubis policy checks private paths before public assets and default rules', () => {
  const config = parse('anubis/botPolicies.yaml') as {
    bots: { action: string; path_regex: string; import: string }[]
    status_codes: Record<string, number>
  }
  const [deny, allow, defaults] = config.bots
  expect(deny.action).toBe('DENY')
  expect(allow.action).toBe('ALLOW')
  checkRoutes(allow.path_regex, deny.path_regex)
  expect(defaults.import).toBe('(data)/meta/default-config.yaml')
  expect(config.status_codes).toEqual({ CHALLENGE: 200, DENY: 403 })
})

test('Traefik sends the challenge and form to the CAPTCHA service and bypasses it for clients', () => {
  const { http } = parse('captcha/traefik.yml') as {
    http: {
      routers: Record<
        string,
        { rule: string; priority: number; middlewares?: string[]; service: string }
      >
    }
  }
  const direct = http.routers['rchat-clients']
  const rules = [...direct.rule.matchAll(/PathRegexp\(`([^`]+)`\)/g)]
  checkRoutes(rules[0][1], rules[1][1])
  expect(direct.rule).toContain('!PathRegexp')
  expect(direct.middlewares).toBeUndefined()
  expect(direct.priority).toBeGreaterThan(http.routers['rchat-pages'].priority)
  expect(http.routers.verify.service).toBe('captcha')
  expect(http.routers['rchat-pages'].middlewares).toEqual(['show-challenge', 'check'])
})
