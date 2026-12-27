import type { Op } from '../api/ops'
import { ask, ops as generated, sendTo, signedInTo } from '../asks'
import { client } from '../client/client'
import { allowsAccountOrigin } from '../client/hosted_policy'
import { useAccount, useStore } from '../client/react'
import type { AccountSession } from '../client/session'
import { built, cell, constant, type Cell, type Live } from '../place/live'
import { useLive } from '../place/react'
import { policyOf, siteDefaults } from '../policy'
import type { RChatState } from '../store_types'

const switches = [
  'profile_posts',
  'guest_posts',
  'public_posts',
  'post_media',
  'post_video',
  'post_audio',
  'post_rss',
  'post_follows',
  'post_replies',
  'post_boosts',
  'post_favorites',
  'post_tags',
  'post_search',
  'post_polls',
  'post_notices',
  'post_bookmarks',
  'social_feed',
  'social_ranking',
  'recommendations',
  'activitypub',
] as const

type Switch = (typeof switches)[number]
type Preferences = Record<
  | Exclude<Switch, 'profile_posts'>
  | 'recommend_posts'
  | 'activitypub_publish'
  | 'activitypub_receive'
  | 'chronological',
  boolean
>
export type SocialPolicy = Preferences & {
  profile_posts: boolean
  allowed: Preferences
  preferences: Preferences
}

// Until the generated table includes this operation, leave access unavailable.
// Assignment also checks the generated response against the fields used here.
const ops: typeof generated & { social_policy?: Op<never, never, never, SocialPolicy, false> } =
  generated

function viewer(s: RChatState) {
  return s.token && !s.guest && !s.signedOut && !s.authExpired && !s.policyPending && !s.streamer
    ? s.me?.username
    : null
}

// A settings event can arrive ahead of the account policy. Never widen an
// effective answer, even when the instance or account just disabled a switch.
function effective(policy: SocialPolicy, state: RChatState) {
  const site = siteDefaults(state)
  const caps = policyOf(state)?.values
  const off = (key: Switch) =>
    site[key] === false || state.settings[key] === false || caps?.[key] === false
  const result = { ...policy }
  const disabled = !policy.profile_posts || off('profile_posts')
  for (const key of switches) {
    if (disabled || off(key)) result[key] = false
  }
  if (!result.public_posts || !site.guests_enabled) result.guest_posts = false
  if (!result.guest_posts) result.post_rss = result.activitypub_publish = false
  // Choosing not to receive suggestions is independent of author opt-in.
  if (!result.guest_posts || off('social_feed') || off('social_ranking') || off('recommendations'))
    result.recommend_posts = false
  if (!result.post_media) result.post_video = result.post_audio = false
  if (!result.activitypub) result.activitypub_publish = result.activitypub_receive = false
  if (!result.social_feed) result.social_ranking = false
  if (!result.social_ranking) {
    result.recommendations = false
    result.chronological = true
  }
  return result
}

function watch(account: AccountSession, value: Cell<SocialPolicy | null>) {
  const { store, lifetime } = account
  let session = lifetime.sessionMark()
  let ended = false
  const scope = built(
    () => {
      const s = store.getState()
      const user = viewer(s)
      const origin = account.conn.origin
      if (
        !user ||
        ended ||
        session.aborted ||
        account.mode === 'parked' ||
        !account.socketAllowed ||
        !client.live().includes(account) ||
        !allowsAccountOrigin(origin) ||
        !signedInTo(account)
      )
        return [] as const
      return [
        session,
        origin,
        user,
        s.token,
        s.settings,
        siteDefaults(s),
        policyOf(s),
        s.policyHint,
        s.policyRevision,
        s.instance?.version,
      ] as const
    },
    parts => (parts.length ? parts : null)
  )
  let at: ReturnType<typeof scope> = null
  let request: AbortController | undefined
  const current = () => at !== null && at === scope()
  function refresh() {
    request?.abort()
    at = scope()
    const pending = (request = new AbortController())
    value.set(null)
    if (!at) return
    // One store change can notify both the account and the client. Let a
    // login transition finish before sending anything on the new connection.
    queueMicrotask(() => {
      const { signal } = pending
      if (signal.aborted || !current() || !ops.social_policy) return
      void sendTo(account, ask.call(ops.social_policy, { signal })).then(
        policy => {
          if (!signal.aborted && current()) value.set(effective(policy, store.getState()))
        },
        () => {} // Refusals and older instances leave all actions unavailable.
      )
    })
  }
  const update = () => {
    if (at !== scope()) refresh()
  }
  const end = () => {
    // Logout ends the session before clearing its credentials in the store.
    ended = true
    session = lifetime.sessionMark()
    session.addEventListener('abort', end, { once: true })
    update()
  }
  session.addEventListener('abort', end, { once: true })
  const offClient = client.subscribe(update)
  const offStore = store.subscribe((s, before) => {
    if (s.token !== before.token) ended = false
    if (s.wsStatus === 'green' && before.wsStatus !== 'green') refresh()
    else update()
  })
  update()
  return {
    current,
    refresh,
    stop() {
      offClient()
      offStore()
      session.removeEventListener('abort', end)
      request?.abort()
      value.set(null)
    },
  }
}

function createAccess(account: AccountSession) {
  const value = cell<SocialPolicy | null>(null)
  let watching: ReturnType<typeof watch> | undefined
  let readers = 0
  return {
    get: () => (watching?.current() ? value.get() : null),
    refresh: () => watching?.refresh(),
    subscribe(changed: () => void) {
      watching ??= watch(account, value)
      readers++
      let active = true
      const off = value.subscribe(() => changed())
      return () => {
        if (!active) return
        active = false
        off()
        if (--readers) return
        watching?.stop()
        watching = undefined
      }
    },
  }
}

const sources = new WeakMap<AccountSession, ReturnType<typeof createAccess>>()

/** Subscribe once per hosted feed scope. Posts and readers share the same
 * request. A null snapshot never grants access, even during a refresh. */
export function socialAccess(account: AccountSession): Live<SocialPolicy | null> {
  let source = sources.get(account)
  if (!source) sources.set(account, (source = createAccess(account)))
  return source
}

/** Discard the previous answer and reload for any views still open after a settings change. */
export function refreshSocialAccess(account: AccountSession): void {
  sources.get(account)?.refresh()
}

const unavailable = constant(null)

/** Effective hosted permissions for the account around this component.
 * Anonymous profile visibility and peer permissions are separate. */
export function useSocialAccess(): SocialPolicy | null {
  const account = useAccount()
  return useLive(useStore(viewer) ? socialAccess(account) : unavailable)
}
