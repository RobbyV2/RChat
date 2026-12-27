import type { HiddenMirror } from '../api/gen'
import { readStart } from '../api/read_start'
import { ask, asked, ops } from '../asks'
import { jsonOr, type Schema } from '../schema'

// These are display checks only. The server validates the full host, including
// the v3 checksum, and chooses the configured transport. No browser navigation.
export function mirrorAddress(mirror: HiddenMirror) {
  return mirror.network === 'tor'
    ? /^http:\/\/[a-z2-7]{56}\.onion$/.test(mirror.origin)
    : mirror.network === 'i2p' && /^http:\/\/[a-z2-7]{51}[aq]\.b32\.i2p$/.test(mirror.origin)
}

const invalid = () => new Error('The server did not return the expected mirror status.')

function send<T>(
  operation: { method: string; path: string; ok: Schema<T> | null },
  body?: unknown
) {
  return asked(
    ask.send(operation.method, operation.path, body, {
      retry: false,
      redirect: 'error',
      cookies: 'omit',
      referrerPolicy: 'same-origin',
      timeoutMs: 110_000,
      cache: 'no-store',
    }),
    async response => {
      if (
        response.redirected ||
        response.status !== 200 ||
        !response.body ||
        !operation.ok ||
        response.headers.get('content-type')?.split(';')[0].trim() !== 'application/json'
      ) {
        void response.body?.cancel().catch(() => {})
        if (response.status === 502)
          throw new Error(
            'The hidden service did not return this site’s signed card. Check the tunnel and proxy.'
          )
        if (response.status === 409) throw new Error('A mirror check is already running.')
        if (response.status === 404)
          throw new Error('Use an administrator session on the primary HTTPS site.')
        if (response.status === 503)
          throw new Error('Check the server configuration and address card capacity.')
        throw invalid()
      }
      const { bytes, cut } = await readStart(response.body, 4096)
      if (cut) throw invalid()
      const result = jsonOr(new TextDecoder().decode(bytes), operation.ok, null)
      if (!result) throw invalid()
      return result
    }
  )
}

export function mirrorInventory() {
  return asked(send(ops.admin_hidden_mirrors), ({ mirrors }) => {
    if (
      mirrors.length > 2 ||
      !mirrors.every(mirrorAddress) ||
      new Set(mirrors.map(m => m.network)).size !== mirrors.length
    )
      throw invalid()
    return mirrors
  })
}

export function verifyMirror(mirror: HiddenMirror) {
  if (!mirrorAddress(mirror)) throw invalid()
  return asked(send(ops.admin_verify_hidden, { origin: mirror.origin, publish: true }), checked => {
    if (
      checked.origin !== mirror.origin ||
      checked.network !== mirror.network ||
      !checked.verified_until
    )
      throw invalid()
    return checked
  })
}
