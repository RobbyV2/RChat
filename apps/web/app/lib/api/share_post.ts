import type { AccountSession } from '../client/session'
import { accountUsername } from '../qualified'
import { parseJson } from '../schema'
import { ops } from './gen'
import { readStart } from './read_start'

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
  const response = await api.send('GET', path, undefined, {
    as: 'nobody',
    trust: 'none',
    cookies: 'omit',
    redirect: 'error',
    referrerPolicy: 'no-referrer',
    cache: 'no-store',
    headers: { Accept: 'application/json' },
    retry: false,
    timeoutMs: 10_000,
    signal,
  })
  if (
    signal.aborted ||
    response.status !== 200 ||
    response.redirected ||
    (response.url && response.url !== base.href + path) ||
    response.headers.get('content-type')?.split(';')[0].trim().toLowerCase() !==
      'application/json' ||
    !response.body
  ) {
    void response.body?.cancel().catch(() => {})
    return null
  }
  const { bytes, cut } = await readStart(response.body, 128 * 1024)
  if (cut || signal.aborted) return null
  const read = parseJson(new TextDecoder().decode(bytes), op.ok)
  return read.ok &&
    read.value.audience === 'public' &&
    read.value.author.username === author &&
    String(read.value.id) === id
    ? read.value
    : null
}
