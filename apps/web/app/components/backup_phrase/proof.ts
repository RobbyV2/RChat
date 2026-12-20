import { ask, ops, sendTo } from '../../lib/asks'
import { seed, derive, phraseMessage } from '../../lib/backup_phrase'
import type { AccountSession } from '../../lib/client/session'
import { b64u } from '../../lib/p2p/canonical'
import { sign } from '../../lib/p2p/keys'

export async function phraseProof(
  account: AccountSession,
  username: string,
  words: string[],
  purpose: string,
  context: string,
  current: () => boolean
) {
  const { nonce, username: owner } = await sendTo(
    account,
    ask.call(ops.challenge, { body: { username } })
  )
  if (!current() || owner !== username) throw new Error('Sign-in expired. Try again.')
  const key = derive(await seed(words), 'account')
  if (!current()) throw new Error('Sign-in expired. Try again.')
  return { nonce, sig: b64u(sign(key, phraseMessage(purpose, owner, nonce, context))) }
}
