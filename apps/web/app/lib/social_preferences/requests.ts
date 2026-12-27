import type { Op } from '../api/ops'
import { ask, ops as generated, sendTo, signedInTo } from '../asks'
import { allowsAccountOrigin } from '../client/hosted_policy'
import type { AccountSession } from '../client/session'
import { refreshSocialAccess, type SocialPolicy } from '../profile_posts/social_access'
import { sameSecret } from '../secret'
import {
  socialAccount,
  socialPatch,
  type Preference,
  type Review,
  type SocialPreferences,
} from '../social_preferences'

// An older client without either generated operation cannot grant access.
const ops: typeof generated & {
  social_policy?: Op<never, never, never, SocialPolicy, false>
  update_social_policy?: Op<never, never, Partial<SocialPreferences>, SocialPolicy, false>
} = generated

function requireSession(account: AccountSession) {
  const state = account.store.getState()
  if (
    account.mode !== 'shown' ||
    !account.socketAllowed ||
    state.policyPending ||
    !socialAccount(state) ||
    !signedInTo(account) ||
    !allowsAccountOrigin(account.conn.origin) ||
    !ops.social_policy ||
    !ops.update_social_policy
  )
    throw new Error('Post and feed settings are unavailable.')
  return {
    username: state.me?.username,
    token: state.token,
    session: account.lifetime.sessionMark(),
    read: ops.social_policy,
    write: ops.update_social_policy,
  }
}

export async function readSocialPreferences(account: AccountSession, signal: AbortSignal) {
  const { read, session } = requireSession(account)
  return sendTo(account, ask.call(read, { signal: AbortSignal.any([session, signal]) }))
}

export async function changeSocialPreference(
  account: AccountSession,
  policy: SocialPolicy,
  key: Preference,
  enabled: boolean,
  confirmation?: Review
) {
  const { username, token, session, write } = requireSession(account)
  const body = socialPatch(policy, key, enabled, confirmation)
  if (!body) throw new Error('Review this setting before changing it.')
  const next = await sendTo(account, ask.call(write, { body, signal: session }))
  const state = account.store.getState()
  if (
    session.aborted ||
    !socialAccount(state) ||
    state.me?.username !== username ||
    !sameSecret(state.token, token)
  )
    return null
  // The settings panel may already be closed. Invalidate that same login's
  // feed and profile readers before the updated choices appear on screen.
  refreshSocialAccess(account)
  return next
}
