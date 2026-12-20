import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { directory, examples, names, setup } from './forward_auth_examples'
import manifest from './forward_auth_examples.names.json'
import { presetHeaders } from '../apps/web/app/lib/identity/proxy_setup'

const read = (file: string) => readFileSync(join(directory, file), 'utf8')
const pages = 'start|callback|sign_out|denied|needs_two_factor'
const approved = presetHeaders('rchat')
const check = (kind: string) => `/_rchat/proxy/auth/${kind}?application=${setup.applicationId}`

test('the deployed examples match the setup page and the server header list', () => {
  for (const [file, text] of Object.entries(examples)) expect(read(file), file).toBe(text)
  expect(names).toEqual(manifest)
  const source = read('../../crates/identity/src/forward.rs')
  const fields = (name: string) => {
    const values = source
      .split('pub const ' + name + ':')[1]
      .split('= [')[1]
      .split('];')[0]
    return Array.from(values.matchAll(/"([^"]+)"/g), m => m[1])
  }
  expect(manifest.headers).toEqual(fields('ALL_HEADERS'))
  expect(manifest.prefixes).toEqual(fields('STRIP_PREFIXES'))
  expect(approved.some(h => /email/i.test(h))).toBe(false)
})

test('nginx separates the default server, the five browser routes and the internal check', () => {
  const config = read('nginx.conf')
  expect(config).toMatch(/listen 443 ssl default_server;\s+ssl_reject_handshake on;\s+return 421;/)
  expect(config).toContain('server_name ' + setup.host + ';')
  expect(config.match(/underscores_in_headers [^;]+;/g)).toEqual(['underscores_in_headers off;'])
  expect(config.match(/ignore_invalid_headers [^;]+;/g)).toEqual(['ignore_invalid_headers on;'])
  expect(config).toContain('location ~ ^/_rchat/proxy/(' + pages + ')$ {')
  expect(config).toContain('location = /_rchat_check {\n    internal;')
  expect(config).toContain('proxy_pass http://' + setup.address + check('nginx') + ';')
  expect(config).toContain('proxy_pass http://' + setup.address + ';\n    proxy_redirect off;')
  expect(config).toContain('proxy_pass_request_headers off;')
  expect(config).toContain('auth_request_set $rchat_start $upstream_http_location;')
  expect(config).toContain('return 302 $rchat_start;')
  expect(config).not.toContain('&rd=$scheme')
  expect(config).toContain('X-Original-URL $scheme://$server_name$request_uri;')
  expect(config).not.toMatch(/\$(?:http_)?host\b/)
  const protectedRoute = config.split('location / {')[1].split('}')[0]
  const headers = Array.from(protectedRoute.matchAll(/proxy_set_header (\S+) (\S+);/g))
  expect(headers.map(m => m[1]).sort()).toEqual([...manifest.headers].sort())
  for (const [, name, value] of headers) {
    const key = name.toLowerCase().replaceAll('-', '_')
    if (approved.includes(name)) {
      expect(value).toBe('$rchat_' + key)
      expect(protectedRoute).toContain('auth_request_set ' + value + ' $upstream_http_' + key + ';')
    } else expect(value).toBe('""')
  }
})

test('Traefik clears all 100 names before the check and copies only approved fields', () => {
  const { http } = Bun.YAML.parse(read('traefik.yml')) as {
    http: {
      routers: Record<
        string,
        { service: string; middlewares?: string[]; rule: string; tls: object }
      >
      middlewares: {
        'rchat-strip': { headers: { customRequestHeaders: Record<string, string> } }
        'rchat-auth': {
          forwardAuth: {
            address: string
            authResponseHeaders: string[]
            trustForwardHeader: boolean
          }
        }
      }
      services: Record<string, { loadBalancer: { servers: { url: string }[] } }>
    }
  }
  const browser = http.routers['protected-rchat']
  const host = 'Host(`' + setup.host + '`)'
  expect(browser.rule).toBe(host + ' && PathRegexp(`^/_rchat/proxy/(' + pages + ')$`)')
  expect(browser.service).toBe('rchat')
  expect(browser.tls).toBeDefined()
  expect(http.routers.protected.rule).toBe(host)
  expect(http.routers.protected.middlewares).toEqual(['rchat-strip', 'rchat-auth'])
  expect(http.routers.protected.tls).toBeDefined()
  expect(http.services.rchat.loadBalancer.servers).toEqual([{ url: 'http://' + setup.address }])
  expect(http.services.protected.loadBalancer.servers).toEqual([
    { url: 'http://' + setup.upstream },
  ])
  const clear = http.middlewares['rchat-strip'].headers.customRequestHeaders
  expect(Object.keys(clear)).toHaveLength(100)
  for (const key of manifest.traefik) expect(clear[key]).toBe('')
  const auth = http.middlewares['rchat-auth'].forwardAuth
  expect(auth.trustForwardHeader).toBe(false)
  expect(auth.address).toBe('http://' + setup.address + check('traefik'))
  expect(auth.authResponseHeaders).toEqual(approved)
})

test('Caddy sends only browser pages with the public host and keeps header operations in order', () => {
  const config = read('Caddyfile')
  expect(config).toStartWith(setup.host + ' {\n')
  expect(config).toContain(
    '@rchat path ' +
      pages
        .split('|')
        .map(p => '/_rchat/proxy/' + p)
        .join(' ')
  )
  expect(config).toContain(
    'handle @rchat {\n\t\treverse_proxy ' + setup.address + ' {\n\t\t\theader_up Host {host}'
  )
  const route = config.split('route {')[1]
  const [strip, authorize] = route.split('forward_auth ' + setup.address + ' {')
  const cleared = Array.from(strip.matchAll(/request_header -(.+)\*/g), m => m[1])
  expect(cleared).toHaveLength(18)
  expect(cleared).toEqual(manifest.caddy)
  expect(authorize).toContain('uri ' + check('caddy'))
  expect(authorize).toContain('header_up Host {upstream_hostport}')
  expect(authorize.match(/copy_headers (.+)/)?.[1].split(' ')).toEqual(approved)
  expect(authorize).toContain('reverse_proxy ' + setup.upstream)
})
