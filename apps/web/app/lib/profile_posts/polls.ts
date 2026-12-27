import type { ProfilePoll, ProfilePollInput } from '../api/gen'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import {
  POLL_DURATION_MAX,
  POLL_DURATION_MIN,
  POLL_OPTION_MAX,
  POLL_OPTIONS_MAX,
  POLL_OPTIONS_MIN,
} from '../polls'
import type { Post, PostSource } from './model'
import { socialAccess } from './social_access'

export type { ProfilePoll, ProfilePollInput }

function validLine(text: string, limit: number) {
  return (
    text.isWellFormed() &&
    !/[\p{Cc}\u2028\u2029\ufffe\uffff]/u.test(text) &&
    Array.from(text).length <= limit
  )
}

export function warningProblem(text?: string | null): string | null {
  return !text || validLine(text.trim(), 200)
    ? null
    : 'Use a single line of up to 200 characters for the content warning.'
}

export function pollProblem(input?: ProfilePollInput): string | null {
  if (!input) return null
  const { options, expires_in: duration } = input
  if (options.length < POLL_OPTIONS_MIN || options.length > POLL_OPTIONS_MAX)
    return 'Use 2 to 20 poll options.'
  const seen = new Set<string>()
  for (const option of options) {
    const text = option.trim()
    if (!text) return 'Fill in each poll option.'
    if (!validLine(text, POLL_OPTION_MAX)) return 'Use one line of up to 100 characters per option.'
    const key = text.toLowerCase()
    if (seen.has(key)) return 'Give each poll option a different name.'
    seen.add(key)
  }
  if (!Number.isInteger(duration) || duration < POLL_DURATION_MIN || duration > POLL_DURATION_MAX)
    return 'Choose a poll duration from 1 minute to 30 days.'
  return null
}

export function validBallot(poll: ProfilePoll, choices: number[]) {
  return (
    choices.length > 0 &&
    (poll.multiple || choices.length === 1) &&
    choices.length <= poll.options.length &&
    new Set(choices).size === choices.length &&
    choices.every(i => Number.isInteger(i) && i >= 0 && i < poll.options.length)
  )
}

// A guest never sees another session's ballot, even during an account change.
// Only the server can release final counts. Local time can stop voting early.
export function pollView(poll: ProfilePoll, signedIn: boolean, now: number) {
  const choices = signedIn ? poll.choices : []
  const visible =
    poll.closed ||
    poll.results === 'always' ||
    (poll.results === 'after_vote' && choices.length > 0)
  const totals =
    visible && poll.voters != null && poll.counts?.length === poll.options.length
      ? { voters: poll.voters, counts: poll.counts }
      : null
  return { choices, totals, closed: poll.closed || now >= poll.expires_at * 1000 }
}

// A missing ballot means close. Capture the session when the controls are
// rendered and reject a late answer after a sign-out, block or policy change.
export async function updatePoll(
  account: AccountSession,
  source: PostSource,
  post: Post,
  session: AbortSignal,
  choices?: number[]
): Promise<ProfilePoll> {
  const id = Number(post.id)
  const revision = source.revision.get()
  const check = () => {
    const s = account.store.getState()
    if (
      session.aborted ||
      session !== account.lifetime.sessionMark() ||
      !source.viewer ||
      !s.token ||
      source.viewer !== s.me?.username ||
      s.guest ||
      s.signedOut ||
      s.authExpired ||
      s.streamer
    )
      throw new Error('The active account changed.')
    if (
      source.kind !== 'hosted' ||
      !post.poll ||
      post.user?.username !== post.author ||
      s.blocked[post.author] ||
      source.revision.get() !== revision ||
      !Number.isSafeInteger(id) ||
      id <= 0 ||
      String(id) !== post.id ||
      (post.audience !== 'public' &&
        post.audience !== 'profile' &&
        !(post.audience === 'private' && source.viewer === post.author))
    )
      throw new Error('This poll is unavailable.')
    if (choices === undefined) {
      if (source.viewer !== post.author) throw new Error('Only the author can close this poll.')
    } else {
      const access = socialAccess(account).get()
      if (
        !access?.profile_posts ||
        !access.post_polls ||
        s.settings.profile_posts === false ||
        s.settings.post_polls === false ||
        s.settings.polls === false
      )
        throw new Error('Voting is unavailable.')
      if (!validBallot(post.poll, choices)) throw new Error('Choose valid poll options.')
    }
  }
  check()
  if (choices && post.poll && pollView(post.poll, true, account.time.now()).closed)
    throw new Error('This poll is closed.')
  const args = { path: { id }, signal: session }
  const result = await sendTo(
    account,
    choices === undefined
      ? ask.call(ops.profile_posts_poll_close, args)
      : ask.call(ops.profile_posts_poll_vote, { ...args, body: { choices } })
  )
  check()
  return result
}
