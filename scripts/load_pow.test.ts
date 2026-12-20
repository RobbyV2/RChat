import { expect, test } from 'bun:test'
import { caller } from './load/pow'

function instance() {
  const requests: { path: string; headers: Headers; body: string }[] = []
  let issued = 0
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(req) {
      const path = new URL(req.url).pathname.slice('/api/v1'.length)
      const body = await req.text()
      requests.push({ path, headers: req.headers, body })
      if (path === '/pow/status') return Response.json({ needs: { general: true } })
      if (path === '/pow/challenge')
        return Response.json({
          alg: 's256',
          challenge: 'local',
          k: 1,
          target: '18446744073709551615',
        })
      if (path === '/pow/token')
        return Response.json({
          token: 'token-' + ++issued,
          expires_at: Math.floor(Date.now() / 1000) + 600,
        })
      if (path === '/limited')
        return new Response(null, { status: 429, headers: { 'Retry-After': '30' } })
      const token = req.headers.get('X-Trust-Token')
      if (!token || (path === '/auth/login' && token === 'token-1'))
        return new Response(null, {
          status: 429,
          headers: {
            'X-Trust-Required': path === '/auth/login' ? 'signin' : 'general; level=2048',
          },
        })
      return Response.json(
        { token },
        { headers: path === '/last' ? { 'X-Trust-Remaining': '0' } : {} }
      )
    },
  })
  return { requests, server, base: server.url.origin }
}
const get = { method: 'GET', headers: {} }
test('concurrent reads and a socket share the same token, renewal replaces it once', async () => {
  const { requests, server, base } = instance()
  try {
    const c = caller(base, 'local-session', '192.0.2.1')
    const reads = await Promise.all([c.send('/api/v1/me', get), c.send('/api/v1/me', get)])
    for (const read of reads) expect(await read.json()).toEqual({ token: 'token-1' })
    expect(requests.filter(r => r.path === '/pow/token')).toHaveLength(1)
    expect(JSON.parse(requests.find(r => r.path === '/pow/challenge')!.body)).toEqual({
      class: 'general',
      min_work: 2048,
    })
    const { headers, token } = await c.socket()
    expect(token).toBe('token-1')
    expect(headers['X-Trust-Client']).toHaveLength(22)
    for (const { headers: h } of requests) {
      expect(h.get('authorization')).toBe('Bearer local-session')
      expect(h.get('x-forwarded-for')).toBe('192.0.2.1')
      expect(h.get('x-trust-client')).toBe(headers['X-Trust-Client'])
    }
    expect(await c.renew(token)).toBe('token-2')
    expect(await c.renew(token)).toBe('token-2')
    expect((await c.send('/api/v1/last', get)).status).toBe(200)
    expect((await c.socket()).token).toBe('token-3')
  } finally {
    server.stop(true)
  }
})
test('retry only a proof refusal and keep the sign-in answer separate from general requests', async () => {
  const { requests, server, base } = instance()
  try {
    const c = caller(base)
    expect((await c.send('/api/v1/limited', get)).status).toBe(429)
    expect(requests).toHaveLength(1)
    expect((await c.socket()).token).toBe('token-1')
    const body = { username: 'local-user', password: 'example' }
    const init = {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    }
    const signedIn = await c.send('/api/v1/auth/login', init, body)
    expect(await signedIn.json()).toEqual({ token: 'token-2' })
    const asked = requests.filter(r => r.path === '/pow/challenge').at(-1)!
    expect(JSON.parse(asked.body)).toEqual({ class: 'signin', username: body.username })
    expect(requests.filter(r => r.path === '/auth/login').map(r => r.body)).toEqual([
      init.body,
      init.body,
    ])
    expect((await c.socket()).token).toBe('token-1')
  } finally {
    server.stop(true)
  }
})
