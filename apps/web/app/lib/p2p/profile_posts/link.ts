import { bytesOf } from '../canonical'
import { isPostId, type PeerPost } from './model'

type Target = Pick<PeerPost, 'author' | 'id'>

// The web server receives only /p/. Resolve the fragment locally with the
// currently selected peer identity, even when the link came from a browser.
export function peerPostUrl(origin: string, { author, id }: Target) {
  return `${origin}/p/#post/${author}/${id}`
}

export function parsePeerPostLink(path: string): Target | null {
  const match = /^\/p\/#post\/([\w-]{43})\/([\w-]{34})$/.exec(path)
  if (!match || !bytesOf(match[1], 32) || !isPostId(match[2])) return null
  return { author: match[1], id: match[2] }
}
