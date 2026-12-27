import { isHost, privateHost } from '../qualified'
import { time } from '../platform/time'
import { readStart } from './read_start'

const CARD_MAX = 64 * 1024
const MEDIA_TYPE = 'application/vnd.rchat.card'
const unavailable = () => new Error('Could not read the signed anchor at this HTTPS address.')

// Only a bare primary supplied by the person can be contacted. Never interpret
// a name record, a card's routes or the home instance's answer as a URL.
export function ensPrimary(origin: string) {
  try {
    const url = new URL(origin)
    return (
      origin.length <= 261 &&
      url.protocol === 'https:' &&
      url.origin === origin &&
      url.port !== '0' &&
      url.hostname.length <= 253 &&
      url.hostname.includes('.') &&
      isHost(url.host) &&
      !privateHost(url.hostname) &&
      !url.hostname.startsWith('[') &&
      !url.hostname.endsWith('.') &&
      !/\.(?:eth|onion|i2p|\d+)$/.test(url.hostname)
    )
  } catch {
    return false
  }
}

export type AnchorRequest = (url: string, init: RequestInit) => Promise<Response>

export async function httpsAnchor(
  origin: string,
  stop: AbortSignal,
  request: AnchorRequest = fetch
) {
  if (!ensPrimary(origin)) throw unavailable()
  const url = origin + '/.well-known/rchat-card?anchor=1'
  const signal = AbortSignal.any([stop, time().deadline(8000)])
  signal.throwIfAborted()
  try {
    const response = await request(url, {
      method: 'GET',
      credentials: 'omit',
      redirect: 'error',
      cache: 'no-store',
      referrerPolicy: 'no-referrer',
      headers: { Accept: MEDIA_TYPE },
      signal,
    })
    if (
      response.status !== 200 ||
      response.redirected ||
      (response.url && response.url !== url) ||
      response.headers.get('content-type')?.split(';')[0].trim().toLowerCase() !== MEDIA_TYPE ||
      Number(response.headers.get('content-length')) > CARD_MAX ||
      !response.body
    ) {
      void response.body?.cancel().catch(() => {})
      throw unavailable()
    }
    const { bytes, cut } = await readStart(response.body, CARD_MAX)
    if (signal.aborted || cut || !bytes.length) throw unavailable()
    return new Blob([bytes])
  } catch {
    throw unavailable()
  }
}
