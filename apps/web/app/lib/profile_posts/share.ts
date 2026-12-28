import { parse } from 'tldts'
import { guestPost, validPostKey } from '../api/share_post'
import { apiBaseOf, signedInTo } from '../asks'
import { allowsAccountOrigin } from '../client/hosted_policy'
import type { AccountSession } from '../client/session'
import { inShell, openInBrowser, sharing } from '../platform'
import { siteDefaults } from '../policy'
import { maskOf } from '../profanity'
import type { RChatState } from '../store_types'
import { hostedPosts } from './hosted'
import { profilePostPath } from './links'
import type { Post, PostSource } from './model'
import { socialAccess, type SocialPolicy } from './social_access'

// A typed public DNS name only. Never discover a server from the post, look up
// a pasted address or silently drop credentials, a path, a port or a query.
function publicOrigin(input: string) {
  const host = /^(?:https:\/\/)?([a-z0-9.-]{1,253})\/?$/i.exec(input)?.[1].toLowerCase()
  if (!host || host.startsWith('.') || host.endsWith('.') || /(^|\.)xn--/.test(host)) return null
  const address = parse(host)
  return address.isIcann && address.domain && !address.isIp ? 'https://' + host : null
}

export function hasPublicOrigin(account: AccountSession) {
  const origin = account.shareOrigin
  return (
    account.mode === 'shown' && account.conn.origin === origin && publicOrigin(origin) === origin
  )
}

export function shareCandidate(
  state: RChatState,
  policy: SocialPolicy | null,
  source: PostSource,
  post: Post
) {
  const site = siteDefaults(state)
  const { author, id } = post
  if (
    source.kind !== 'hosted' ||
    post.audience !== 'public' ||
    post.user?.username !== author ||
    !validPostKey(author, id) ||
    state.streamer ||
    state.signedOut ||
    state.authExpired ||
    state.policyPending ||
    state.blocked[author] === true ||
    maskOf(state, author === source.viewer)(author) !== author ||
    !state.settingsLoaded ||
    !site.guests_enabled ||
    !site.profile_posts ||
    !site.public_posts ||
    !site.guest_posts
  )
    return false
  if (!source.viewer) return !state.me && !state.token
  return (
    !state.guest &&
    !!state.token &&
    state.me?.username === source.viewer &&
    !!policy?.profile_posts &&
    policy.public_posts &&
    policy.guest_posts
  )
}

// Prepare while the share dialog is open. Both the OS picker and opening a
// new tab need a fresh user gesture, so neither happens in the GET callback.
export async function reviewPostShare(
  account: AccountSession,
  source: PostSource,
  post: Post,
  request: AbortSignal
) {
  const signal = AbortSignal.any([request, account.lifetime.sessionMark()])
  const origin = account.shareOrigin
  const base = apiBaseOf(account)
  const { author, id } = post
  const revision = source.revision.get()
  const access = source.viewer ? socialAccess(account) : null
  const policy = access?.get() ?? null
  const { settings, token, guest } = account.store.getState()
  const current = () => {
    const state = account.store.getState()
    return (
      !signal.aborted &&
      account.mode === 'shown' &&
      account.conn.origin === origin &&
      account.shareOrigin === origin &&
      allowsAccountOrigin(origin) &&
      apiBaseOf(account) === base &&
      post.author === author &&
      post.id === id &&
      source.revision.get() === revision &&
      state.settings === settings &&
      state.token === token &&
      state.guest === guest &&
      signedInTo(account) === !!source.viewer &&
      (source.viewer ? access?.get() === policy : typeof account.credentialTarget !== 'string') &&
      shareCandidate(state, policy, source, post)
    )
  }
  if (
    !current() ||
    !hasPublicOrigin(account) ||
    hostedPosts(account, null).revision !== source.revision
  )
    return null
  const guestView = await guestPost(account, author, id, signal).catch(() => null)
  if (
    !guestView ||
    !current() ||
    !!guestView.sensitive !== !!post.sensitive ||
    (guestView.content_warning || '') !== (post.content_warning || '') ||
    guestView.created_at * 1000 !== post.created ||
    (guestView.edited_at === null ? null : guestView.edited_at * 1000) !== post.edited
  )
    return null

  const link = origin + profilePostPath({ kind: 'hosted', author, id })
  const until = account.time.elapsed() + 30_000
  const valid = () => current() && account.time.elapsed() < until
  const platform = sharing(account, valid)
  return {
    link,
    native: platform.canShare() ? () => (valid() ? platform.share({ url: link }) : null) : null,
    draft(input: string) {
      const server = publicOrigin(input)
      if (!server || server === origin) return null
      return {
        server,
        async open() {
          if (!valid()) return false
          const url = server + '/share?' + new URLSearchParams({ text: link })
          if (inShell()) await openInBrowser(url)
          else platform.openOriginal(url)
          return true
        },
      }
    },
  }
}

export type PostShare = Awaited<ReturnType<typeof reviewPostShare>>
