import { apiBaseOf } from './asks'
import { clientConsent } from './api/public'
import { readDocument } from './api/representation'
import { ops } from './api/gen'
import { apiRoot } from './api_version'
import { challengeOf, errorText, INTENT_TTL_MS, newVerifier, parseReturn } from './sso'
import { allowsAccountOrigin } from './client/hosted_policy'
import type { AccountSession } from './client/session'
import { time } from './platform/time'

export const CLIENT_SSO = 'rchat-client-sso'
export function clientLogin(owner: AccountSession, provider: string, signal: AbortSignal) {
  const origin = owner.conn.origin
  if (!allowsAccountOrigin(origin) || signal.aborted) throw Error(errorText('expired'))
  // Reserve the window during the click, before asynchronous PKCE hashing.
  const popup = window.open('about:blank', '_blank', 'popup,width=520,height=720')
  if (!popup) throw Error(errorText('popup'))
  const verifier = newVerifier()
  return new Promise<{ code: string; verifier: string }>((resolve, reject) => {
    let challenge = '',
      settled = false
    const finish = (code?: string, message = errorText('denied')) => {
      if (settled) return
      settled = true
      timer()
      closed()
      window.removeEventListener('message', onMessage)
      signal.removeEventListener('abort', abort)
      if (!popup.closed) popup.close()
      if (code) resolve({ code, verifier })
      else reject(Error(message))
    }
    const abort = () => finish(undefined, errorText('expired'))
    const onMessage = (event: MessageEvent) => {
      if (event.source !== popup || event.origin !== origin || event.data?.type !== CLIENT_SSO)
        return
      if (!allowsAccountOrigin(origin) || signal.aborted) return abort()
      if (event.data.error) {
        const result = parseReturn(
          new URLSearchParams({ error: String(event.data.error) }).toString()
        )
        return finish(
          undefined,
          result && 'error' in result ? errorText(result.error) : errorText('failed')
        )
      }
      if (!challenge || event.data.challenge !== challenge) return
      if (event.data.ready === true) {
        popup.postMessage({ type: CLIENT_SSO, ack: true, challenge }, origin)
        return
      }
      if (typeof event.data.code === 'string' && /^[a-f0-9]{64}$/.test(event.data.code))
        finish(event.data.code)
    }
    const closed = time().every(300, () => {
      if (popup.closed) finish()
    })
    const timer = time().after(INTENT_TTL_MS, abort)
    window.addEventListener('message', onMessage)
    signal.addEventListener('abort', abort, { once: true })
    void challengeOf(verifier)
      .then(value => {
        if (settled) return
        challenge = value
        const start = new URL(
          apiRoot(apiBaseOf(owner)) + '/auth/oidc/' + encodeURIComponent(provider) + '/start',
          origin
        )
        start.search = new URLSearchParams({
          return: 'client',
          origin: location.origin,
          challenge,
        }).toString()
        popup.location.replace(start.href)
      })
      .catch(() => finish(undefined, errorText('unavailable')))
  })
}

export interface ConsentResult {
  origin: string
  challenge: string
  code?: string
  loopback_state?: string
}

// The destination comes from the issuing instance's consent record. Never
// interpolate a hostname or path supplied by the browser's URL fragment.
export function loopbackReturn(details: ConsentResult, allow: boolean): string {
  const match = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{3,4})$/.exec(details.origin)
  const state = details.loopback_state ?? ''
  if (
    !match ||
    Number(match[1]) < 1024 ||
    Number(match[1]) > 65535 ||
    !/^[A-Za-z0-9_-]{43}$/.test(state) ||
    (allow && !/^[a-f0-9]{64}$/.test(details.code ?? ''))
  )
    throw Error(errorText('expired'))
  const url = new URL('http://127.0.0.1:' + match[1] + '/sso')
  if (allow) url.searchParams.set('code', details.code!)
  else url.searchParams.set('error', 'denied')
  url.searchParams.set('state', state)
  return url.href
}
export async function decideClientConsent(
  receipt: string,
  action: 'describe' | 'allow' | 'cancel'
): Promise<ConsentResult> {
  const result = await clientConsent({ receipt, action }).send()
  if (!result.ok) throw Error(errorText('expired'))
  const read = ops.client_consent.ok?.parse(await readDocument(result))
  if (!read?.ok) throw Error(errorText('expired'))
  const { origin, challenge, code, loopback_state } = read.value
  return {
    origin,
    challenge,
    ...(code === null ? {} : { code }),
    ...(loopback_state === null ? {} : { loopback_state }),
  }
}
