// A fresh site for each browser scenario. Only the local web build is shared.
import { mkdtemp, rm } from 'node:fs/promises'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import type { AuthResp } from '../../apps/web/app/lib/api/gen'

export const freePort = () =>
  new Promise<number>((accept, reject) => {
    const server = createServer()
    server.once('error', reject)
    server.listen(0, '127.0.0.1', () => {
      const address = server.address()
      server.close(() => {
        if (address && typeof address === 'object') accept(address.port)
        else reject(new Error('No local port available'))
      })
    })
  })

function site(base: string) {
  const password = crypto.randomUUID()
  const api = async <T>(
    path: string,
    method: string,
    token?: string,
    body?: unknown,
    status?: number
  ): Promise<T> => {
    const response = await fetch(base + '/api/v1' + path, {
      method,
      headers: {
        'Content-Type': 'application/json',
        ...(token ? { Authorization: 'Bearer ' + token } : {}),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
    if (status === undefined ? !response.ok : response.status !== status) {
      const failure = (await response.json().catch(() => null)) as {
        reason?: { field?: string }
      } | null
      const field = failure?.reason?.field
      throw new Error(
        method + ' ' + path + ' returned ' + response.status + (field ? ' for ' + field : '')
      )
    }
    return response.json() as Promise<T>
  }
  const register = async (username: string) =>
    (
      await api<AuthResp>('/auth/register', 'POST', undefined, {
        username,
        password,
        avatar_kind: 'identicon',
      })
    ).token
  return { base, password, api, register }
}

export type Site = ReturnType<typeof site>

export async function withSite(
  run: (instance: Site) => Promise<void>,
  options: { port?: number; env?: Record<string, string> } = {}
) {
  const port = options.port ?? (await freePort())
  const base = 'http://127.0.0.1:' + port
  const dir = await mkdtemp(join(tmpdir(), 'rchat-identity-'))
  try {
    const server = Bun.spawn([resolve(process.env.RCHAT_SERVER ?? 'target/debug/server')], {
      cwd: dir,
      env: {
        DATABASE_URL: join(dir, 'site.db'),
        HOST: '127.0.0.1',
        HOSTNAME: '127.0.0.1',
        PORT: process.env.RCHAT_WEB_PORT ?? '3000',
        SERVER_PORT: String(port),
        APP_MODE: 'full',
        FEATURE_POW: 'on',
        POW_WHO: 'none',
        POW_SIGNIN: 'off',
        POW_EXEMPT_LOOPBACK: 'on',
        POW_EXEMPT_ACCOUNT_DAYS: '3650',
        FEATURE_ONBOARDING: 'off',
        FEATURE_TWO_FACTOR: 'on',
        FEATURE_BACKUP_PHRASE: 'on',
        TWO_FACTOR_REMEMBER_DAYS: '30',
        SERVER_REGISTRATION: 'open',
        AUTH_PASSWORD_LOGIN: 'on',
        FEATURE_FILE_UPLOADS: 'on',
        P2P_ATTACHMENTS: 'on',
        E2EE: 'on',
        PEERJS_BUILTIN: 'true',
        RARE_REQUESTS_PER_HOUR: '0',
        RARE_REQUESTS_PER_DAY: '0',
        RUST_LOG: 'error',
        ...options.env,
      },
      stdout: 'ignore',
      stderr: 'inherit',
    })
    try {
      const deadline = Date.now() + 60_000
      while (server.exitCode === null && Date.now() < deadline) {
        const ready = await fetch(base + '/api/ready').catch(() => null)
        if (ready?.ok) return await run(site(base))
        await Bun.sleep(100)
      }
      throw new Error('The local server failed to start')
    } finally {
      server.kill('SIGTERM')
      await server.exited
    }
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
