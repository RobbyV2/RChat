import { describe, expect, test } from 'bun:test'
import { handler } from './server'

const keys = {
  siteKey: 'site-key',
  secretKey: 'verification-secret',
  cookieSecret: '0123456789abcdef'.repeat(2),
}
const origin = 'https://chat.example'
const check = (cookie = '', agent = 'browser') =>
  new Request(origin + '/check', { headers: { 'user-agent': agent, cookie } })
const submit = (field: string, redir: string, token = 'answer') =>
  new Request(origin + '/verify', {
    method: 'POST',
    headers: { 'user-agent': 'browser' },
    body: new URLSearchParams({ [field]: token, redir }),
  })

for (const [provider, field, endpoint] of [
  [
    'turnstile',
    'cf-turnstile-response',
    'https://challenges.cloudflare.com/turnstile/v0/siteverify',
  ],
  ['hcaptcha', 'h-captcha-response', 'https://api.hcaptcha.com/siteverify'],
  ['recaptcha', 'g-recaptcha-response', 'https://www.google.com/recaptcha/api/siteverify'],
] as const) {
  describe(provider, () => {
    test('the configured provider alone receives the response and the secret', async () => {
      const seen: Request[] = []
      const fake = Bun.serve({
        hostname: '127.0.0.1',
        port: 0,
        async fetch(req) {
          seen.push(req.clone())
          return Response.json({ success: (await req.formData()).get('response') === 'answer' })
        },
      })
      try {
        let time = 1800000000000
        const destinations: string[] = []
        const send = handler(
          { ...keys, provider },
          async (url, init) => {
            destinations.push(String(url))
            return fetch(fake.url, init)
          },
          () => time
        )
        expect((await send(check())).status).toBe(401)
        const target = '/s/school/?q=1&b=2'
        const page = await send(
          new Request(origin + '/challenge?' + new URLSearchParams({ redir: target }))
        )
        const html = await page.text()
        expect(html).toContain('data-sitekey="site-key"')
        expect(html).toContain('value="/s/school/?q=1&amp;b=2"')
        expect(html).not.toContain(keys.secretKey)
        expect((await send(submit('other', target))).status).toBe(400)
        const done = await send(submit(field, target))
        expect(destinations).toEqual([endpoint])
        expect(seen[0].method).toBe('POST')
        expect(Object.fromEntries(await seen[0].formData())).toEqual({
          secret: keys.secretKey,
          response: 'answer',
        })
        expect(done.status).toBe(303)
        expect(done.headers.get('Location')).toBe(target)
        const set = done.headers.get('Set-Cookie')!
        expect(set).toContain('Max-Age=86400; Secure; HttpOnly; SameSite=Lax')
        const cookie = set.split(';')[0]
        expect((await send(check('other=x; ' + cookie))).status).toBe(200)
        expect((await send(check(cookie, 'different browser'))).status).toBe(401)
        expect(
          (await send(check(cookie.slice(0, -1) + (cookie.endsWith('A') ? 'B' : 'A')))).status
        ).toBe(401)
        time += 86400000
        expect((await send(check(cookie))).status).toBe(401)
        const denied = await send(submit(field, target, 'rejected'))
        expect(denied.status).toBe(403)
        expect(denied.headers.has('Set-Cookie')).toBe(false)
      } finally {
        fake.stop(true)
      }
    })
  })
}

test('both the form and a direct submission keep redirects local', async () => {
  const send = handler({ ...keys, provider: 'turnstile' }, async () =>
    Response.json({ success: true })
  )
  for (const redir of [
    'https://other.example',
    '//other.example',
    '/\\other.example',
    '/a/..//other.example',
    '/\n/other.example',
  ]) {
    const challenge = await send(
      new Request(origin + '/challenge?' + new URLSearchParams({ redir }))
    )
    expect(await challenge.text()).toContain('name="redir" value="/"')
    const done = await send(submit('cf-turnstile-response', redir))
    expect(done.headers.get('location')).toBe('/')
  }
})
test('a failed provider request never grants access', async () => {
  expect(() => handler({ ...keys, provider: 'hcaptcha', cookieSecret: '' })).toThrow()
  const send = handler({ ...keys, provider: 'hcaptcha' }, async () => Response.error())
  const res = await send(submit('h-captcha-response', '/'))
  expect(res.status).toBe(503)
  expect(res.headers.has('Set-Cookie')).toBe(false)
  expect((await send(new Request(origin + '/api/v1/health'))).status).toBe(404)
})

test('a proxy can return the visitor to a local page including its query', async () => {
  const send = handler({ ...keys, provider: 'turnstile' })
  for (const req of [
    new Request(
      origin + '/challenge?' + new URLSearchParams({ redir: origin + '/login/?a=1&b=2' })
    ),
    new Request(origin + '/challenge', { headers: { 'X-Original-URI': '/login/?a=1&b=2' } }),
  ]) {
    expect(await (await send(req)).text()).toContain('value="/login/?a=1&amp;b=2"')
  }
})
