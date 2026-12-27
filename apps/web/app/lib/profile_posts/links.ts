import { parsePeerPostLink, peerPostUrl } from '../p2p/profile_posts/link'
import { accountUsername } from '../qualified'
import { parseAccountPath } from '../view'

export interface ProfilePostTarget {
  kind: 'hosted' | 'peer'
  author: string
  id: string
}

export type ProfileLinkTarget = ProfilePostTarget | { kind: 'profile'; author: string }

export const profilePath = (author: string) => `/users/${encodeURIComponent(author)}/`

// Only the immutable post key travels in a link. As with peer place links, a fresh
// browser requests /p/ without disclosing either peer identifier to the instance.
export function profilePostPath({ kind, author, id }: ProfilePostTarget) {
  return kind === 'peer' ? peerPostUrl('', { author, id }) : `${profilePath(author)}posts/${id}/`
}

export function parseProfileLink(href: string): ProfileLinkTarget | null {
  const path = parseAccountPath(href)?.path
  if (!path) return null
  const peer = parsePeerPostLink(path)
  if (peer) return { kind: 'peer', ...peer }
  // Only the path identifies a hosted author and post. Never take a viewer,
  // server, or grant from a shared query string or fragment.
  const pathname = path.split(/[?#]/, 1)[0]
  const match =
    /^\/users\/([^/]+)\/posts\/([1-9]\d*)\/?$/.exec(pathname) ??
    /^\/users?\/([^/]+)\/?$/.exec(pathname)
  if (!match) return null
  const [, raw, id] = match
  if (id && !Number.isSafeInteger(Number(id))) return null
  try {
    const author = accountUsername(decodeURIComponent(raw))
    if (!author || author === '.' || author === '..' || /[\\/]/.test(author)) return null
    return id ? { kind: 'hosted', author, id } : { kind: 'profile', author }
  } catch {
    return null
  }
}

export function parseProfilePostPath(href: string): ProfilePostTarget | null {
  const target = parseProfileLink(href)
  return target?.kind === 'profile' ? null : target
}
