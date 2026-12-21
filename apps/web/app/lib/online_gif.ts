import { privateHost } from './qualified'
import type { Brand } from './schema'
import type { Gif } from './types'

// A provider file link may enter a message. A signed picker preview may only be
// loaded from this site's preview endpoint. Neither is an import source.
export type GifLink = string & Brand<'gif_link'>

function fileAddress(raw: string): URL | null {
  if (raw.length > 4096 || !/^https?:\/\//i.test(raw) || /[\s\\\p{Cc}\p{Cf}]/u.test(raw))
    return null
  try {
    const url = new URL(raw)
    const host = url.hostname.replace(/\.$/, '')
    const path = decodeURIComponent(url.pathname)
    if (
      url.username ||
      url.password ||
      !host.includes('.') ||
      privateHost(host) ||
      /\.(?:internal|lan|home|home\.arpa)$/.test(host) ||
      /\/gifs\/file\/?$/i.test(path) ||
      /[\\\p{Cc}]/u.test(path)
    )
      return null
    return url
  } catch {
    return null
  }
}

// A provider can use expiring, signed thumbnails behind the site's proxy.
// Never put an access token, signed download or fragment in a public message.
function fileLink(raw: string): raw is GifLink {
  const url = fileAddress(raw)
  if (!url || url.hash) return false
  for (const key of url.searchParams.keys()) {
    if (
      /^(?:key|api[_-]?key|access[_-]?token|token|auth|authorization|signature|sig|password|secret|x-amz-.*|x-goog-.*)$/i.test(
        key
      )
    )
      return false
  }
  return true
}

export function onlineGif({ id, url, preview, title, width, height }: Gif) {
  if (
    !fileLink(url) ||
    preview.length > 16_384 ||
    !Number.isInteger(width) ||
    !Number.isInteger(height) ||
    width < 1 ||
    height < 1 ||
    width > 4096 ||
    height > 4096
  )
    return null
  const path = preview.replace(/^\/api\/v1(?=\/)/, '')
  if (!path.startsWith('/gifs/file?') || path.includes('#')) return null
  const query = new URLSearchParams(path.slice(path.indexOf('?') + 1))
  const small = query.get('u')
  if (
    Array.from(query).length !== 3 ||
    !small ||
    !fileAddress(small) ||
    !/^\d+$/.test(query.get('e') ?? '') ||
    !/^[a-f0-9]{64}$/.test(query.get('s') ?? '')
  )
    return null
  return { id, link: url, path, label: title.trim() || 'GIF', width, height }
}
