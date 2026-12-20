import { randomBytes } from 'node:crypto'
import { trust } from '../pow/solve.mjs'

type Answer = { token: string; expires_at: number }
type RequestOptions = { method: string; body?: string; headers: Record<string, string> }

function readAnswer(value: unknown): Answer {
  if (
    !value ||
    typeof value !== 'object' ||
    !('token' in value) ||
    typeof value.token !== 'string' ||
    !value.token ||
    !('expires_at' in value) ||
    typeof value.expires_at !== 'number' ||
    !Number.isSafeInteger(value.expires_at)
  )
    throw Error('Invalid trust token response')
  return { token: value.token, expires_at: value.expires_at }
}

export function caller(base: string, session?: string, address?: string) {
  const device: Record<string, string> = { 'X-Trust-Client': randomBytes(16).toString('base64url') }
  if (address) device['X-Forwarded-For'] = address
  const headers = { ...device, ...(session ? { Authorization: 'Bearer ' + session } : {}) }
  let current: Answer | undefined
  let solving: Promise<Answer> | undefined
  const general = async (minWork?: number): Promise<Answer> => {
    if (!solving) {
      solving = trust(base, session, 'general', undefined, { headers: device, minWork })
        .then(value => (current = readAnswer(value)))
        .finally(() => {
          solving = undefined
        })
    }
    return solving
  }
  const held = () => (current && current.expires_at > Date.now() / 1000 ? current.token : undefined)
  return {
    async send(path: string, init: RequestOptions, body?: unknown) {
      const attempt = (token?: string) =>
        fetch(base + path, {
          ...init,
          redirect: 'error',
          headers: { ...init.headers, ...headers, ...(token ? { 'X-Trust-Token': token } : {}) },
        })
      let sent = held()
      let response = await attempt(sent)
      const required = response.headers.get('x-trust-required')
      if (response.status === 429 && required) {
        const [kind, ...args] = required.split(';').map(value => value.trim())
        if (kind !== 'general' && kind !== 'signin') return response
        const work = args.find(arg => /^level=[0-9]{1,15}$/.test(arg))
        const minWork = work ? Number(work.slice(6)) : undefined
        await response.body?.cancel()
        if (kind === 'signin') {
          const name =
            body &&
            typeof body === 'object' &&
            'username' in body &&
            typeof body.username === 'string'
              ? body.username
              : undefined
          const grant = await trust(base, undefined, kind, name, { headers: device, minWork })
          sent = readAnswer(grant).token
        } else {
          const newer = held()
          sent = newer && newer !== sent ? newer : (await general(minWork)).token
        }
        response = await attempt(sent)
      }
      if (
        sent &&
        current?.token === sent &&
        (response.headers.get('x-trust-renew') === '1' ||
          response.headers.get('x-trust-remaining') === '0')
      )
        current = undefined
      return response
    },
    async socket() {
      let token = held()
      if (!token) {
        const response = await fetch(base + '/api/v1/pow/status', { headers, redirect: 'error' })
        if (response.status === 404) await response.body?.cancel()
        else {
          if (!response.ok) throw Error('Trust status returned HTTP ' + response.status)
          const status = (await response.json()) as { needs: { general: boolean } }
          if (status.needs.general) token = (await general()).token
        }
      }
      return { headers: device, token }
    },
    async renew(previous?: string) {
      const newer = held()
      if (newer && previous !== newer) return newer
      return (await general()).token
    },
  }
}

const callers = new Map<string, ReturnType<typeof caller>>()
export function loadClient(base: string, session?: string, address?: string) {
  const key = JSON.stringify([base, session, address])
  const old = callers.get(key)
  if (old) return old
  const next = caller(base, session, address)
  callers.set(key, next)
  return next
}
