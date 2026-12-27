import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import routes from '../deploy/routes.json'
import presets from '../assets/forward_auth_presets.json'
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
  '/.well-known/rchat-domain/nonce',
  '/fed/rchat.fed.v1.InstanceService/Hello',
  '/.well-known/webfinger',
  '/ap/users/alex/inbox',
  '/brand/icon',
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
  '/federated',
  '/branding',
  '/apps/',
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

test('nginx obtains identity from its internal check only on the exact sign-in route', () => {
  const conf = read('nginx/auth_request.conf')
  const signIn = conf.split('location = /forward-auth {')[1].split('}')[0]
  const common = read('nginx/common.conf'),
    strip = read('nginx/strip.conf')
  expect(signIn).toContain('auth_request /oauth2/auth;')
  expect(signIn).toContain('include /etc/nginx/rchat/secret.conf;')
  expect(conf.match(/secret\.conf/g)).toHaveLength(1)
  expect(conf.match(/include \/etc\/nginx\/rchat\/strip.conf;/g)).toHaveLength(2)
  expect(conf).toContain('proxy_pass_request_headers off;')
  expect(strip).toContain('proxy_set_header X-RChat-Proxy-Secret "";')
  expect(registry).toContain('FORWARD_AUTH_SECRET_HEADER=X-RChat-Proxy-Secret')
  for (const [name, preset] of Object.entries(presets)) {
    for (const [field, header] of Object.entries(preset)) {
      if (field === 'separator') continue
      const clear = 'proxy_set_header ' + header + ' "";'
      expect(common + strip).toContain(clear)
      if (name === 'oauth2-proxy') {
        const variable = signIn.split('proxy_set_header ' + header + ' ')[1].split(';')[0]
        expect(signIn).toContain(
          'auth_request_set ' +
            variable +
            ' $upstream_http_' +
            header.toLowerCase().replaceAll('-', '_') +
            ';'
        )
      } else expect(common).toContain(clear)
    }
  }
})

const identity = new Set([
  ...Object.values(presets).flatMap(preset =>
    Object.entries(preset)
      .filter(([key]) => key !== 'separator')
      .map(([, header]) => header)
  ),
  'X-RChat-Proxy-Secret',
])
const copied = [
  ...new Set([
    presets.authelia.subject,
    presets.authelia.user,
    presets.authelia.name,
    presets.authelia.groups,
  ]),
]

test('Traefik checks only pages and authenticates only the exact sign-in route', () => {
  type Router = { rule: string; priority: number; middlewares: string[]; service: string }
  const { http } = parse('traefik/dynamic.yml') as {
    http: {
      routers: Record<string, Router>
      middlewares: {
        'strip-identity': { headers: { customRequestHeaders: Record<string, string> } }
        'check-page': { forwardAuth: { address: string } }
      }
      services: { rchat: { loadBalancer: { healthCheck: { path: string } } } }
    }
  }
  const api = http.routers['rchat-api']
  const pages = http.routers['rchat-pages']
  const rules = [...api.rule.matchAll(/PathRegexp\(`([^`]+)`\)/g)]
  checkRoutes(rules[0][1], rules[1][1])
  expect(api.rule).toContain('!PathRegexp')
  expect(pages.rule).toContain('!PathRegexp(`' + rules[1][1] + '`)')
  expect(api.priority).toBeGreaterThan(pages.priority)
  expect(api.middlewares).toEqual(['strip-identity'])
  expect(pages.middlewares).toEqual(['strip-identity', 'check-page'])
  expect(http.middlewares['check-page'].forwardAuth.address).toEndWith(
    '/.within.website/x/cmd/anubis/api/check'
  )
  expect(http.services.rchat.loadBalancer.healthCheck.path).toBe('/api/v1/ready')
  for (const field of identity)
    expect(http.middlewares['strip-identity'].headers.customRequestHeaders[field]).toBe('')
  const { http: signin } = parse('traefik/signin.yml') as {
    http: {
      routers: Record<string, Router>
      middlewares: {
        identify: { forwardAuth: { authResponseHeaders: string[] } }
        attest: { headers: { customRequestHeaders: Record<string, string> } }
      }
    }
  }
  const entry = signin.routers['rchat-signin']
  expect(entry.rule).toEndWith('&& Path(`/forward-auth`)')
  expect(entry.priority).toBeGreaterThan(api.priority)
  expect(entry.middlewares).toEqual(['strip-identity', 'identify', 'attest'])
  expect(signin.middlewares.identify.forwardAuth.authResponseHeaders).toEqual(copied)
  expect(signin.middlewares.attest.headers.customRequestHeaders['X-RChat-Proxy-Secret']).toContain(
    'env "FORWARD_AUTH_SECRET"'
  )
})

test('Caddy clears identity before routing and copies only verified fields on sign-in', () => {
  const config = read('caddy/Caddyfile'),
    signin = read('caddy/signin.caddy')
  const rule = (name: string) => config.match(new RegExp('@' + name + ' path_regexp (\\S+)'))![1]
  checkRoutes(rule('clients'), rule('private'))
  const before = config.split('handle @clients')[0]
  for (const name of identity) expect(before).toContain('request_header -' + name + '\n')
  expect(config).toContain('health_uri /api/v1/ready')
  expect(config).not.toMatch(/lb_health_uri|flush_interval|\{env.FORWARD_AUTH_SECRET\}/)
  expect(config.indexOf('import /etc/caddy/optional/')).toBeGreaterThan(
    config.indexOf('handle @clients')
  )
  expect(signin).toStartWith('handle /forward-auth {')
  expect(signin).toContain('forward_auth authelia:9091')
  expect(signin).toContain('copy_headers ' + copied.join(' '))
  expect(
    signin.indexOf('request_header X-RChat-Proxy-Secret {env.FORWARD_AUTH_SECRET}')
  ).toBeGreaterThan(signin.indexOf('copy_headers'))
  const [major, minor, patch] = read('caddy/compose.yml')
    .match(/image: caddy:(\d+)\.(\d+)\.(\d+)/)!
    .slice(1)
    .map(Number)
  expect(major * 1000000 + minor * 1000 + patch).toBeGreaterThanOrEqual(2011002)
})

test('Cloudflare blocks private paths before the tunnel origin and excludes clients from its WAF challenge', () => {
  const { ingress } = parse('cloudflare/tunnel.yml') as {
    ingress: { path?: string; service: string }[]
  }
  expect(ingress.map(route => route.service)).toEqual([
    'http_status:404',
    'http://rchat:3000',
    'http_status:404',
  ])
  const rules = [
    ...read('cloudflare/README.md').matchAll(/not http.request.uri.path matches r"([^"]+)"/g),
  ]
  checkRoutes(rules[0][1], rules[1][1])
  checkRoutes(rules[0][1], ingress[0].path!)
  const script = read('cloudflare/trusted-proxies.sh')
  for (const family of ['v4', 'v6'])
    expect(script).toContain('https://www.cloudflare.com/ips-' + family)
  expect(script).toContain('TRUSTED_PROXIES=')
})

test('only the configured proxy reports the client address', () => {
  for (const [service, folder, file, header] of [
    ['traefik', 'traefik', 'compose.yml', 'x-forwarded-for'],
    ['caddy', 'caddy', 'compose.yml', 'x-real-ip'],
    ['cloudflared', 'cloudflare', 'compose.tunnel.yml', 'cf-connecting-ip'],
  ]) {
    const { services } = parse(folder + '/' + file) as {
      services: Record<
        string,
        {
          ports?: string[]
          environment: Record<string, string>
          networks: { default: { ipv4_address: string } }
        }
      >
    }
    expect(services.rchat.ports).toBeUndefined()
    const env = services.rchat.environment
    expect(env.TRUSTED_PROXIES).toBe(services[service].networks.default.ipv4_address)
    expect(env.CLIENT_IP_HEADER).toBe(header)
    for (const name of Object.keys(env))
      expect(registry).toMatch(new RegExp('^(# )?' + name + '=', 'm'))
    expect(read(folder + '/README.md')).toContain('Network check')
  }
})

test('HAProxy sends PROXY v2 on backend checks and supports long lived connections', () => {
  const config = read('haproxy/haproxy.cfg')
  expect(config).toContain('timeout tunnel 1h')
  expect(config).toContain('check send-proxy-v2')
  expect(config).toContain('http-check send meth GET uri /api/v1/ready')
  expect(config).toContain('http-check expect status 200')
  const blocked = new RegExp(config.match(/deny_status 404 if \{ path_reg (\S+)/)![1])
  for (const path of clients) expect(blocked.test(path), path).toBe(false)
  for (const path of privatePaths) expect(blocked.test(path), path).toBe(true)
  for (const name of ['PROXY_PROTOCOL', 'PROXY_PROTOCOL_PEERS', 'CLIENT_IP_HEADER']) {
    expect(registry).toContain(name + '=')
    expect(read('haproxy/README.md')).toContain(name + '=')
  }
})

test('only the Gateway pages route asks Anubis and the split routes retain priority', () => {
  type Rule = {
    matches?: { path: { type: string; value: string } }[]
    backendRefs: { name: string }[]
  }
  type Resource = {
    kind: string
    metadata: { name: string }
    spec: {
      rules: Rule[]
      targetRefs: { name: string }[]
      extAuth: { failOpen: boolean; http: { backendRefs: { name: string; port: number }[] } }
    }
  }
  const docs = parse('k8s/gateway-anubis.example.yaml') as Resource[]
  const route = (name: string) =>
    docs.find(d => d.kind === 'HTTPRoute' && d.metadata.name === name)!.spec
  const policy = docs.find(d => d.kind === 'SecurityPolicy')!.spec
  expect(docs.some(d => d.kind === 'Gateway')).toBe(true)
  expect(policy.targetRefs.map(ref => ref.name)).toEqual(['rchat-pages'])
  expect(policy.extAuth.failOpen).toBe(false)
  expect(policy.extAuth.http.backendRefs).toEqual([{ name: 'anubis', port: 8080 }])
  const backend = (parse('k8s/httproute.yaml') as Resource).spec.rules
  const index = backend.length - 1
  expect(read('k8s/README.md')).toContain('/spec/rules/' + index + '/matches/0/path/value')
  expect(backend[index].matches![0].path.value).toBe('/')
  const mapping = (which: string, rules: Rule[]) =>
    rules.flatMap(r =>
      r.matches!.map(m => ({
        ...m.path,
        which,
        service: r.backendRefs[0].name,
      }))
    )
  const matches = [
    ...mapping('split', backend.slice(0, index)),
    ...mapping('assets', route('rchat-assets').rules),
    ...mapping('pages', route('rchat-pages').rules),
  ].sort((a, b) => b.value.length - a.value.length)
  const choose = (s: string) =>
    matches.find(
      m =>
        m.value === s ||
        (m.type === 'PathPrefix' && (m.value === '/' || s.startsWith(m.value + '/')))
    )
  for (const path of clients) expect(choose(path)?.which, path).toMatch(/^(assets|split)$/)
  for (const path of privatePaths) expect(choose(path)?.service, path).toBe('rchat-deny')
  for (const path of pages) expect(choose(path)?.which, path).toBe('pages')
  expect(read('k8s/ingress-nginx.example.yaml')).toStartWith('# Legacy')
})

test('CrowdSec groups failed sign-ins and invalid work by address, without counting ordinary token renewal', () => {
  const parser = parse('crowdsec/parsers/rchat-security.yaml') as {
    filter: string
    statics: { meta?: string; expression?: string }[]
  }
  expect(parser.statics.find(x => x.meta === 'source_ip')?.expression).toBe(
    'evt.Unmarshaled.rchat.client'
  )
  const config = parse('crowdsec/compose.yml') as {
    services: Record<string, { environment: Record<string, string>; ports?: string[] }>
  }
  expect(config.services.rchat.environment.SECURITY_LOG).toBe('on')
  expect(config.services.crowdsec.ports).toBeUndefined()
  expect(config.services.rchat.ports).toBeUndefined()
  const sources = parse('crowdsec/acquis.yaml') as { labels: { type: string } }[]
  expect(sources.map(s => s.labels.type)).toEqual(['rchat', 'traefik'])
  for (const [file, event] of [
    ['signin-bf', 'signin_failed'],
    ['pow-abuse', 'pow_failed'],
  ]) {
    const scenario = parse('crowdsec/scenarios/rchat-' + file + '.yaml') as {
      filter: string
      groupby: string
      capacity: number
    }
    expect(scenario.groupby).toBe('evt.Meta.source_ip')
    expect(scenario.capacity).toBeGreaterThan(0)
    expect(parser.filter).toContain(event)
    expect(scenario.filter).toContain("evt.Meta.rchat_event == '" + event + "'")
    expect(scenario.filter).not.toMatch(/pow_wait|pow_refused/)
  }
  expect(read('crowdsec/README.md')).toContain('Network check')
})
