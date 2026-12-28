import type { AccountSession } from '../client/session'
import { accountUsername } from '../qualified'
import { ops } from './gen'
import { readStart } from './read_start'
import { isDocument, parseDocument } from './representation'

const POST_LIMIT = 128 * 1024

export function validPostKey(author: string, id: string) {
  return (
    /^[1-9]\d*$/.test(id) &&
    Number.isSafeInteger(Number(id)) &&
    accountUsername(author) === author &&
    author !== '.' &&
    author !== '..' &&
    !/[\\/\p{C}\p{Zl}\p{Zp}]/u.test(author)
  )
}

// A signed-in read, an RSS feed or a grant for a particular server cannot
// establish that a visitor can open this individual post from a bare link.
export async function guestPost(
  account: AccountSession,
  author: string,
  id: string,
  signal: AbortSignal
) {
  const { api, shareOrigin } = account
  const op = ops.profile_posts_get_post
  const base = new URL(api.base, shareOrigin)
  if (
    signal.aborted ||
    !validPostKey(author, id) ||
    !op?.ok ||
    api.origin() !== shareOrigin ||
    shareOrigin !== account.conn.origin ||
    ![shareOrigin + '/api', shareOrigin + '/api/v1'].includes(base.href)
  )
    return null

  const path = op.path.replace('{username}', encodeURIComponent(author)).replace('{id}', id)
  const response = await api.sendOperation(op, path, undefined, {
    as: 'nobody',
    trust: 'none',
    cookies: 'omit',
    redirect: 'error',
    referrerPolicy: 'no-referrer',
    cache: 'no-store',
    retry: false,
    timeoutMs: 10_000,
    signal,
  })
  if (
    signal.aborted ||
    response.status !== 200 ||
    response.redirected ||
    (response.url && response.url !== base.href + path) ||
    !isDocument(response) ||
    !response.body
  ) {
    void response.body?.cancel().catch(() => {})
    return null
  }
  const { bytes, cut } = await readStart(response.body, POST_LIMIT)
  if (cut || signal.aborted) return null
  const post = parseDocument(response, bytes, POST_LIMIT, op.ok)
  return post?.audience === 'public' && post.author.username === author && String(post.id) === id
    ? post
    : null
}
