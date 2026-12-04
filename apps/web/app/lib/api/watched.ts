// A request whose body is watched as it leaves. `fetch` does not say how much of a body is sent,
// so a watched request goes through XMLHttpRequest and comes back as the Response a fetch gives.

// How much of the body is sent, of how much.
export type Sent = (bytes: number, total: number) => void

// What the transport uses of XMLHttpRequest.
export type Carrier = Pick<
  XMLHttpRequest,
  | 'withCredentials'
  | 'responseType'
  | 'status'
  | 'statusText'
  | 'response'
  | 'onload'
  | 'onerror'
  | 'onabort'
  | 'open'
  | 'setRequestHeader'
  | 'getAllResponseHeaders'
  | 'send'
  | 'abort'
> & { readonly upload: Pick<XMLHttpRequestUpload, 'onprogress'> }

export interface WatchedRequest {
  method: string
  headers: Record<string, string>
  body: XMLHttpRequestBodyInit | null
  credentials: RequestCredentials
  signal?: AbortSignal
}

// XMLHttpRequest always sends the cookies of its own origin: a request that omits them there
// cannot be watched.
export const watchable = (url: string, credentials: RequestCredentials, page: string) =>
  credentials !== 'omit' || new URL(url, page).origin !== new URL(page).origin

const headersOf = (raw: string) => {
  const headers = new Headers()
  for (const line of raw.split('\r\n')) {
    const at = line.indexOf(':')
    if (at <= 0) continue
    try {
      headers.append(line.slice(0, at).trim(), line.slice(at + 1).trim())
    } catch {
      // A header this page may not read or name.
    }
  }
  return headers
}

const BODILESS = new Set([204, 205, 304])

// Sends the request and tells `sent` how its body leaves. Fails like a fetch does: a TypeError
// when the instance cannot be reached, an AbortError when `signal` stops it.
export function sendWatched(
  url: string,
  request: WatchedRequest,
  sent: Sent,
  make: () => Carrier = () => new XMLHttpRequest()
): Promise<Response> {
  return new Promise((resolve, reject) => {
    const { signal } = request
    const stopped = () => new DOMException('The request was stopped', 'AbortError')
    if (signal?.aborted) {
      reject(stopped())
      return
    }
    const carrier = make()
    const stop = () => carrier.abort()
    const over = () => signal?.removeEventListener('abort', stop)
    carrier.open(request.method, url)
    carrier.withCredentials = request.credentials === 'include'
    carrier.responseType = 'blob'
    for (const [name, value] of Object.entries(request.headers))
      carrier.setRequestHeader(name, value)
    carrier.upload.onprogress = ev => {
      if (ev.lengthComputable) sent(ev.loaded, ev.total)
    }
    carrier.onload = () => {
      over()
      try {
        const body = BODILESS.has(carrier.status) ? null : (carrier.response as Blob | null)
        resolve(
          new Response(body, {
            status: carrier.status,
            statusText: carrier.statusText,
            headers: headersOf(carrier.getAllResponseHeaders()),
          })
        )
      } catch {
        reject(new TypeError('The answer could not be read'))
      }
    }
    carrier.onerror = () => {
      over()
      reject(new TypeError('The request could not be sent'))
    }
    carrier.onabort = () => {
      over()
      reject(stopped())
    }
    signal?.addEventListener('abort', stop, { once: true })
    carrier.send(request.body)
  })
}
