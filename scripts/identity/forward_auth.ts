// Exercise the distributed configurations over TLS with a fresh local server.
// Requires Docker on Linux, curl and openssl. Only loopback listeners are opened.
import assert from 'node:assert/strict'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { snippet, type ProxyKind } from '../../apps/web/app/lib/identity/proxy_setup'
import { freePort, withSite, type Site } from './instance'
import { decision, until } from './provider'
import type {
  AdminListedAccount,
  ConnectedApplication,
  ProxySite,
  ProxySites,
} from '../../apps/web/app/lib/api/gen'
import { verifyJws, type Jwks } from './rp/oidc'

const host = 'wiki.example.com'
const origin = 'https://' + host
const services = {
  nginx: 'nginx:1.29-alpine',
  traefik: 'traefik:v3.6.7',
  caddy: 'caddy:2.11.2-alpine',
}

async function command(args: string[]) {
  const child = Bun.spawn(args, { stdout: 'pipe', stderr: 'pipe' })
  const [status, stdout, stderr] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ])
  if (status !== 0) throw Error(`${args[0]} failed (${status}): ${stderr.trim()}`)
  return stdout.trim()
}

async function configure(dir: string, kind: ProxyKind, port: number, text: string) {
  const listen = '127.0.0.1:' + port
  if (kind === 'nginx') {
    const blocks = text.replaceAll('listen 443 ssl', 'listen ' + listen + ' ssl')
    await writeFile(
      join(dir, 'nginx.conf'),
      `events {}
http {
  access_log off;
  ssl_certificate /config/cert.pem;
  ssl_certificate_key /config/key.pem;
  ${blocks}
}
`
    )
    return ['nginx', '-c', '/config/nginx.conf', '-g', 'daemon off;']
  }
  if (kind === 'traefik') {
    await writeFile(
      join(dir, 'traefik.yml'),
      text +
        `
tls:
  certificates:
    - certFile: /config/cert.pem
      keyFile: /config/key.pem
`
    )
    return [
      '--providers.file.filename=/config/traefik.yml',
      '--entrypoints.websecure.address=' + listen,
      '--global.checknewversion=false',
      '--global.sendanonymoususage=false',
    ]
  }
  const config = text.replace(
    host + ' {',
    `{
  admin off
  auto_https off
  https_port ${port}
}
https://${host} {
  bind 127.0.0.1
  tls /config/cert.pem /config/key.pem`
  )
  await writeFile(join(dir, 'Caddyfile'), config)
  return ['caddy', 'run', '--config', '/config/Caddyfile']
}

async function runProxy(
  kind: ProxyKind,
  site: Site,
  session: string,
  id: string,
  upstream: string
) {
  const dir = await mkdtemp(join(tmpdir(), 'rchat-check-'))
  const name = 'rchat-check-' + crypto.randomUUID()
  let started = false
  try {
    await command([
      'openssl',
      'req',
      '-x509',
      '-newkey',
      'rsa:2048',
      '-nodes',
      '-days',
      '1',
      '-subj',
      '/CN=' + host,
      '-addext',
      'subjectAltName=DNS:' + host,
      '-keyout',
      join(dir, 'key.pem'),
      '-out',
      join(dir, 'cert.pem'),
    ])
    const port = await freePort()
    const text = snippet(kind, {
      applicationId: id,
      host,
      address: new URL(site.base).host,
      upstream,
      preset: 'rchat',
    })
    const args = await configure(dir, kind, port, text)
    await command([
      'docker',
      'run',
      '--rm',
      '--detach',
      '--network',
      'host',
      '--name',
      name,
      '--mount',
      `type=bind,source=${dir},target=/config,readonly`,
      services[kind],
      ...args,
    ])
    started = true
    const jar = join(dir, 'jar')
    await writeFile(jar, '')
    const visit = async (url: URL) => {
      assert.equal(url.origin, origin)
      const result = await command([
        'curl',
        '-sS',
        '--max-time',
        '5',
        '--noproxy',
        '*',
        '--connect-to',
        host + ':443:127.0.0.1:' + port,
        '--cacert',
        join(dir, 'cert.pem'),
        '-b',
        jar,
        '-c',
        jar,
        '--output',
        join(dir, 'response'),
        '-w',
        '%{response_code} %{redirect_url}',
        url.href,
      ])
      const [status, redirect] = result.split(' ')
      return { status: Number(status), next: () => new URL(redirect) }
    }
    const target = new URL('/pages/start?section=first&tab=a%2Bb', origin)
    await until(async () => {
      const result = await visit(target).catch(() => null)
      return result?.status === 302
    }, kind + ' to accept connections and redirect to sign-in')
    const signIn = async (account: string) => {
      const start = (await visit(target)).next()
      assert.equal(start.pathname, '/_rchat/proxy/start')
      const consent = await visit(start)
      assert.equal(consent.status, 303)
      const callback = await decision(site, account, consent.next())
      return visit(callback)
    }
    const returned = await signIn(session)
    assert.equal(returned.status, 303)
    assert.equal(returned.next().href, target.href)
    assert.equal((await visit(target)).status, 200)
    assert.equal(await readFile(join(dir, 'response'), 'utf8'), 'Signed in as carol')
    const ended = await visit(new URL('/_rchat/proxy/sign_out', origin))
    assert.equal(ended.status, 303)
    assert.equal((await visit(target)).status, 302)
    console.log(kind + ' passed sign-in, protected navigation, identity headers and sign-out')
    if (kind === 'caddy') {
      assert.equal((await signIn(session)).status, 303)
      assert.equal((await visit(target)).status, 200)
      const grants = await site.api<ConnectedApplication[]>('/me/grants', 'GET', session)
      const access = grants.find(g => g.application.id === id)
      assert(access)
      await site.api('/me/grants/' + access.id, 'DELETE', session)
      assert.equal((await visit(target)).status, 302)
      await accountRule(site, session, id, signIn)
      assert.equal((await visit(target)).status, 302)
      console.log('Grant removal and account reuse checks passed')
    }
  } finally {
    if (started) await command(['docker', 'rm', '-f', name]).catch(() => {})
    await rm(dir, { recursive: true, force: true })
  }
}

// A listed account remains the original account, even after someone else registers its name.
async function accountRule(
  site: Site,
  admin: string,
  id: string,
  signIn: (account: string) => Promise<{ status: number }>
) {
  const account = async () => {
    const users = await site.api<AdminListedAccount[]>('/admin/users?q=dana', 'GET', admin)
    const dana = users.find(user => user.username === 'dana')
    assert(dana?.uid)
    return dana.uid
  }
  await site.register('dana')
  const uid = await account()
  const path = '/admin/proxy_applications'
  const list = async () => {
    const { applications } = await site.api<ProxySites>(path, 'GET', admin)
    const app = applications.find(application => application.id === id)
    assert(app)
    return app
  }
  const app = await list()
  const update = {
    rev: app.rev,
    settings: { ...app.settings, everyone: false, accounts: [uid] },
  }
  const changed = await site.api<ProxySite>(path + '/' + id, 'PUT', admin, update)
  assert.equal(changed.accounts[0].username, 'dana')
  await site.api(path + '/' + id, 'PUT', admin, update, 409)
  await site.api('/admin/users/dana', 'DELETE', admin)
  let replacement = ''
  await until(async () => {
    // Purge runs in the background and releases the username when it finishes.
    replacement = await site.register('dana').catch(() => '')
    return !!replacement
  }, 'the username to be released')
  assert.notEqual(await account(), uid)
  assert.equal((await list()).accounts[0].username, null)
  assert.equal((await signIn(replacement)).status, 403)
}

export async function forwardAuth() {
  const port = await freePort()
  const base = 'http://127.0.0.1:' + port
  await withSite(
    async site => {
      const session = await site.register('carol')
      const { id } = await site.api<{ id: string }>('/admin/proxy_applications', 'POST', session, {
        name: 'Wiki',
        hosts: [host],
      })
      const jwks = (await (await fetch(site.base + '/oauth/jwks')).json()) as Jwks
      const service = Bun.serve({
        hostname: '127.0.0.1',
        port: 0,
        async fetch(request) {
          const fields = request.headers
          const signed = fields.get('X-RChat-Assertion')
          if (!signed || fields.get('X-RChat-User') !== 'carol')
            return new Response('Missing identity', { status: 403 })
          const proof = await verifyJws(signed, jwks)
          assert.equal(proof.header.typ, 'rchat-proxy+jwt')
          assert.equal(proof.claims.iss, site.base)
          assert.equal(proof.claims.aud, id)
          assert.equal(proof.claims.sub, fields.get('X-RChat-Subject'))
          assert.equal(proof.claims.preferred_username, 'carol')
          assert(Number(proof.claims.exp) > Date.now() / 1000)
          return new Response('Signed in as carol')
        },
      })
      try {
        for (const kind of ['nginx', 'traefik', 'caddy'] as const)
          await runProxy(kind, site, session, id, '127.0.0.1:' + service.port)
      } finally {
        service.stop(true)
      }
    },
    {
      port,
      env: {
        APP_MODE: 'api-only',
        PUBLIC_URL: base,
        FORWARD_AUTH_HOSTS: host,
        FORWARD_AUTH_CHECK_PEERS: '127.0.0.1',
      },
    }
  )
}
if (import.meta.main) await forwardAuth()
