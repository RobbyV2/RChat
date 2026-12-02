import { readFileSync } from 'node:fs'

// The settings of the bridge process, from its environment. A missing or malformed one stops
// the start with its name.

export interface BridgeEnv {
  // Where the server of the instance answers, on loopback or a private network.
  apiUrl: string
  secret: string
  dataDir: string
}

type Vars = Record<string, string | undefined>

const given = (env: Vars, name: string) => {
  const value = env[name]?.trim()
  return value ? value : null
}

const secretOf = (env: Vars) => {
  const direct = given(env, 'BRIDGE_SECRET')
  if (direct) return direct
  const file = given(env, 'BRIDGE_SECRET_FILE')
  if (!file) throw new Error('BRIDGE_SECRET or BRIDGE_SECRET_FILE must be set')
  let text: string
  try {
    text = readFileSync(file, 'utf8').trim()
  } catch {
    throw new Error('BRIDGE_SECRET_FILE cannot be read')
  }
  if (!text) throw new Error('BRIDGE_SECRET_FILE is empty')
  return text
}

export const bridgeEnv = (env: Vars): BridgeEnv => {
  const port = given(env, 'SERVER_PORT') ?? '3000'
  const apiUrl = given(env, 'BRIDGE_API_URL') ?? `http://127.0.0.1:${port}`
  let url: URL
  try {
    url = new URL(apiUrl)
  } catch {
    throw new Error('BRIDGE_API_URL must be an http or https URL')
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:')
    throw new Error('BRIDGE_API_URL must be an http or https URL')
  return {
    apiUrl: url.origin,
    secret: secretOf(env),
    dataDir: given(env, 'BRIDGE_DATA_DIR') ?? '/data/bridge',
  }
}

// The address of the link on the server at `apiUrl`.
export const linkUrl = (apiUrl: string) => {
  const url = new URL('/api/v1/internal/bridge/link', apiUrl)
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:'
  return url.href
}
