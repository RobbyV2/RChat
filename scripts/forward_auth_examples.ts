// Generate the same proxy configuration an administrator sees in RChat.
import { mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import {
  ALL_HEADERS,
  STRIP_PREFIXES,
  caddyPrefixes,
  snippet,
  traefikKeys,
  type Setup,
} from '../apps/web/app/lib/identity/proxy_setup'

export const directory = join(import.meta.dir, '..', 'deploy', 'forward-auth')
export const setup: Setup = {
  applicationId: 'application_7Qk',
  host: 'wiki.example.com',
  address: 'rchat:3000',
  upstream: 'wiki:8080',
  preset: 'rchat',
}

export const names = {
  headers: ALL_HEADERS,
  prefixes: STRIP_PREFIXES,
  traefik: traefikKeys(),
  caddy: caddyPrefixes(),
}

export const examples = {
  'nginx.conf': snippet('nginx', setup),
  'traefik.yml': snippet('traefik', setup),
  Caddyfile: snippet('caddy', setup),
}

if (import.meta.main) {
  mkdirSync(directory, { recursive: true })
  for (const [file, contents] of Object.entries(examples))
    writeFileSync(join(directory, file), contents)
  const path = join(import.meta.dir, 'forward_auth_examples.names.json')
  const { format, resolveConfig } = await import('prettier')
  writeFileSync(
    path,
    await format(JSON.stringify(names), { ...(await resolveConfig(path)), filepath: path })
  )
}
