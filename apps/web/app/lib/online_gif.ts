import { privateHost } from './qualified'
import type { Brand } from './schema'
import type { Gif } from './types'

// A provider file link may enter a message. A signed picker preview may only be
// loaded from this site's preview endpoint. Neither is an import source.
export type GifLink = string & Brand<'gif_link'>

function fileLink(raw: string): raw is GifLink {
  if (raw.length > 4096 || !/^https?:\/\//i.test(raw) || /[\s\\\p{Cc}\p{Cf}]/u.test(raw)) return false
  try {
    const url = new URL(raw)
    return !url.username && !url.password && url.hostname.includes('.') &&
      !privateHost(url.hostname) && !/\/(?:api\/v1\/)?gifs\/file\/?$/i.test(url.pathname)
  } catch {
    return false
  }
}

export function onlineGif({ id, url, preview, title, width, height }: Gif) {
  if (!fileLink(url) || preview.length > 16_384 ||
    !Number.isInteger(width) || !Number.isInteger(height) ||
    width < 1 || height < 1 || width > 4096 || height > 4096) return null
  const path = preview.replace(/^\/api\/v1(?=\/)/, '')
  if (!path.startsWith('/gifs/file?') || path.includes('#')) return null
  const query = new URLSearchParams(path.slice(path.indexOf('?') + 1))
  const small = query.get('u')
  if (query.size !== 2 || !small || !fileLink(small) || !/^[a-f0-9]{64}$/.test(query.get('s') ?? ''))
    return null
  return { id, link: url, path, label: title.trim() || 'GIF', width, height }
}
