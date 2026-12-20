// Optional HTML gate. The chat server and its API have no CAPTCHA dependency.
import { createHmac, timingSafeEqual } from 'node:crypto'

const providers = {
  turnstile: {
    script: 'https://challenges.cloudflare.com/turnstile/v0/api.js',
    widget: 'cf-turnstile',
    token: 'cf-turnstile-response',
    endpoint: 'https://challenges.cloudflare.com/turnstile/v0/siteverify',
  },
  hcaptcha: {
    script: 'https://js.hcaptcha.com/1/api.js',
    widget: 'h-captcha',
    token: 'h-captcha-response',
    endpoint: 'https://api.hcaptcha.com/siteverify',
  },
  recaptcha: {
    script: 'https://www.google.com/recaptcha/api.js',
    widget: 'g-recaptcha',
    token: 'g-recaptcha-response',
    endpoint: 'https://www.google.com/recaptcha/api/siteverify',
  },
}

type Options = {
  provider: keyof typeof providers
  siteKey: string
  secretKey: string
  cookieSecret: string
}
const lifetime = 86400
const local = (path: string | null) => {
  if (
    !path ||
    path.length > 2048 ||
    !path.startsWith('/') ||
    path.startsWith('//') ||
    path.includes('\\')
  )
    return '/'
  if (Array.from(path).some(c => c.charCodeAt(0) < 32 || c.charCodeAt(0) === 127)) return '/'
  const base = 'https://example.invalid'
  const url = new URL(path, base)
  if (url.origin !== base || url.pathname.startsWith('//')) return '/'
  return url.pathname + url.search + url.hash
}
// Traefik supplies an absolute URL. Preserve only a matching site's path and query.
const destination = (url: URL, original: string | null) => {
  const raw = original ?? url.searchParams.get('redir')
  if (!raw || raw.startsWith('/')) return local(raw)
  const target = URL.parse(raw)
  return target && target.host === url.host && /^https?:$/.test(target.protocol)
    ? local(target.pathname + target.search)
    : '/'
}
const escapeHtml = (s: string) =>
  s
    .replaceAll('&', '&amp;')
    .replaceAll('"', '&quot;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
const headers = {
  'Cache-Control': 'private, no-store',
  'Referrer-Policy': 'no-referrer',
  'X-Content-Type-Options': 'nosniff',
  'X-Frame-Options': 'DENY',
}
const reply = (status: number, text = '') => new Response(text, { status, headers })

export function handler(
  options: Options,
  request: (url: string, init: RequestInit) => Promise<Response> = fetch,
  now = Date.now
) {
  const { provider, siteKey, secretKey, cookieSecret } = options
  if (!Object.hasOwn(providers, provider)) throw Error('Choose turnstile, hcaptcha or recaptcha')
  if (!siteKey || !secretKey || cookieSecret.length < 32 || cookieSecret === secretKey)
    throw Error(
      'Set the provider keys and a separate CAPTCHA_COOKIE_SECRET of at least 32 characters'
    )
  const service = providers[provider]
  const tag = (expires: number, agent: string) =>
    createHmac('sha256', cookieSecret)
      .update(JSON.stringify([provider, siteKey, expires, agent]))
      .digest('base64url')
  const valid = (cookie: string, agent: string, t: number) => {
    const value = cookie
      .split(';')
      .map(part => part.trim())
      .find(part => part.startsWith('rcaptcha='))
      ?.slice('rcaptcha='.length)
    if (!value || !/^\d{1,12}\.[\w-]{43}$/.test(value)) return false
    const [stamp, mac] = value.split('.')
    const expires = Number(stamp)
    return (
      expires > t &&
      expires <= t + lifetime &&
      timingSafeEqual(Buffer.from(mac), Buffer.from(tag(expires, agent)))
    )
  }
  return async (req: Request) => {
    const url = new URL(req.url)
    const agent = req.headers.get('user-agent') ?? ''
    const t = Math.floor(now() / 1000)
    if (url.pathname === '/check' && req.method === 'GET') {
      return reply(valid(req.headers.get('cookie') ?? '', agent, t) ? 200 : 401)
    }
    if (url.pathname === '/challenge' && req.method === 'GET') {
      const redir = escapeHtml(destination(url, req.headers.get('x-original-uri')))
      return new Response(
        `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Verify your browser</title>
<script src="${service.script}" async defer></script></head>
<body><main><h1>Verify your browser</h1>
<form action="/verify" method="post">
<input type="hidden" name="redir" value="${redir}">
<div class="${service.widget}" data-sitekey="${escapeHtml(siteKey)}"></div>
<button type="submit">Continue</button></form></main></body></html>`,
        { headers: { ...headers, 'Content-Type': 'text/html; charset=utf-8' } }
      )
    }
    if (url.pathname !== '/verify' || req.method !== 'POST') return reply(404, 'Not found')
    if (
      req.headers.get('content-type')?.split(';')[0].trim() !== 'application/x-www-form-urlencoded'
    )
      return reply(415)
    const form = new URLSearchParams(await req.text())
    const token = form.get(service.token)
    if (!token || token.length > 8192) return reply(400, 'Complete the verification first.')
    try {
      const res = await request(service.endpoint, {
        method: 'POST',
        body: new URLSearchParams({ secret: secretKey, response: token }),
        redirect: 'error',
        signal: AbortSignal.timeout(5000),
      })
      if (!res.ok) return reply(503, 'Verification service unavailable.')
      const answer = (await res.json()) as { success?: boolean }
      if (answer?.success !== true) return reply(403, 'Verification failed. Try again.')
    } catch {
      return reply(503, 'Verification service unavailable.')
    }
    const expires = t + lifetime
    return new Response(null, {
      status: 303,
      headers: {
        ...headers,
        Location: local(form.get('redir')),
        'Set-Cookie': `rcaptcha=${expires}.${tag(expires, agent)}; Path=/; Max-Age=${lifetime}; Secure; HttpOnly; SameSite=Lax`,
      },
    })
  }
}

if (import.meta.main) {
  const env = Bun.env
  Bun.serve({
    port: 8924,
    maxRequestBodySize: 16384,
    fetch: handler({
      provider: (env.CAPTCHA_PROVIDER ?? 'turnstile') as Options['provider'],
      siteKey: env.CAPTCHA_SITE_KEY ?? '',
      secretKey: env.CAPTCHA_SECRET_KEY ?? '',
      cookieSecret: env.CAPTCHA_COOKIE_SECRET ?? '',
    }),
  })
}
