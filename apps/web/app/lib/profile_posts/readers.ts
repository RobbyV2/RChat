import { client } from '../client/client'
import { allowsAccountOrigin } from '../client/hosted_policy'
import type { AccountSession } from '../client/session'
import { feedAvailable } from '../feed_navigation'
import type { P2pApp } from '../p2p/app/runtime'
import { isContact } from '../p2p/letters/store'
import { built, type Live } from '../place/live'
import { hostedPosts } from './hosted'
import type { PostSource } from './model'
import { mutedAuthors } from './mutes'
import { peerPosts } from './peer'
import { socialAccess } from './social_access'
import type { FeedPermissions } from './timeline'

// References to the precise sessions in the open feed. Neither the selection
// nor its cursors are persisted or transferred between accounts.
export interface FeedReader {
  key: string
  account: AccountSession
  app: P2pApp | null
  source: PostSource
  policy?: FeedPermissions
  current: () => boolean
  visible: (author: string) => boolean
}

const keys = new WeakMap<object, number>()
let last = 0
function localKey(handle: object) {
  if (!keys.has(handle)) keys.set(handle, ++last)
  return String(keys.get(handle))
}

function signedIn(account: AccountSession) {
  const s = account.store.getState()
  return (
    !!s.me &&
    !s.guest &&
    !s.signedOut &&
    !s.authExpired &&
    !s.policyPending &&
    !s.streamer &&
    account.mode !== 'parked' &&
    account.socketAllowed &&
    client.live().includes(account) &&
    allowsAccountOrigin(account.conn.origin)
  )
}

function ready(app: P2pApp) {
  const s = app.useP2p.getState()
  return (
    s.enabled &&
    !!s.me &&
    !s.reader &&
    !s.elsewhere &&
    s.movedAt === null &&
    s.movingAt === null &&
    app.isCurrent() &&
    app.owner.identities.get(app.localId) === app &&
    app.owner.store.getState().settings.p2p &&
    s.account === app.owner.store.getState().me?.username
  )
}

// The guest view belongs to its foreground connection alone. Never add it to
// the identity chooser or reuse a member's permissions, cursor or preferences.
export function guestReader(account: AccountSession): FeedReader | null {
  const session = account.lifetime.sessionMark()
  const { settings } = account.store.getState()
  const origin = account.conn.origin
  const current = () => {
    const s = account.store.getState()
    return (
      !session.aborted &&
      s.guest &&
      s.settings === settings &&
      account.conn.origin === origin &&
      account.mode === 'shown' &&
      allowsAccountOrigin(origin) &&
      feedAvailable(s)
    )
  }
  if (!current()) return null
  return {
    key: localKey(session),
    account,
    app: null,
    source: hostedPosts(account, null),
    current,
    visible: author => current() && account.store.getState().blocked[author] !== true,
    policy: {
      profile_posts: true,
      social_feed: true,
      guest_posts: true,
      public_posts: true,
      post_media: !!settings.post_media,
      post_video: !!settings.post_video,
      post_audio: !!settings.post_audio,
      post_follows: false,
      post_search: false,
      post_notices: false,
      post_bookmarks: false,
      post_favorites: false,
      activitypub: false,
      activitypub_receive: false,
      social_ranking: false,
      recommendations: false,
      chronological: true,
    },
  }
}

type PolicySource = (account: AccountSession) => Live<FeedPermissions | null>

function forAccount(account: AccountSession, policyFor: PolicySource): FeedReader[] {
  if (!signedIn(account)) return []
  const session = account.lifetime.sessionMark()
  const origin = account.conn.origin
  const source = hostedPosts(account, null)
  const current = () =>
    !session.aborted &&
    account.conn.origin === origin &&
    signedIn(account) &&
    account.store.getState().me?.username === source.viewer
  const key = JSON.stringify([localKey(session), origin, source.viewer])
  const readers: FeedReader[] = []
  const access = policyFor(account)
  const policy = access.get()
  if (policy?.profile_posts && policy.social_feed) {
    const live = () => current() && access.get() === policy
    readers.push({
      key,
      account,
      source,
      policy,
      app: null,
      current: live,
      visible: author => live() && account.store.getState().blocked[author] !== true,
    })
  }
  for (const app of account.identities.list()) {
    const peer = app.p2p.profilePosts()
    const viewer = app.useP2p.getState().me
    if (!peer || !viewer || !ready(app)) continue
    const live = () =>
      current() &&
      ready(app) &&
      app.p2p.profilePosts() === peer &&
      app.useP2p.getState().me === viewer
    readers.push({
      key: key + '/' + localKey(peer) + '/' + viewer,
      account,
      app,
      source: peerPosts(app, peer, viewer),
      current: live,
      visible: author =>
        live() &&
        (author === viewer || isContact(app.useP2p.getState().contacts.find(c => c.ik === author))),
    })
  }
  return readers
}

// A block, identity replacement or logout invalidates the whole displayed page,
// even while another server or a slow contact is still answering.
export function feedReaders(
  accounts: readonly AccountSession[],
  policyFor: PolicySource = socialAccess
): Live<FeedReader[]> {
  const get = built(
    () =>
      accounts.flatMap(a => {
        const s = a.store.getState()
        return [
          a.lifetime.sessionMark(),
          a.conn.origin,
          signedIn(a),
          policyFor(a).get(),
          mutedAuthors(a).get(),
          s.me?.username,
          s.blocked,
          s.settings.p2p,
          ...a.identities.list().flatMap(app => {
            const p = app.useP2p.getState()
            return [app, ready(app), p.me, p.contacts, app.p2p.profilePosts()]
          }),
        ]
      }),
    () => accounts.flatMap(a => forAccount(a, policyFor))
  )
  return {
    get,
    subscribe(changed) {
      const stops = accounts.flatMap(a => {
        let off: (() => void)[] = []
        const bind = () => {
          off.forEach(stop => stop())
          off = a.identities.list().map(app => app.useP2p.subscribe(changed))
        }
        bind()
        let session = a.lifetime.sessionMark()
        const ended = () => {
          session = a.lifetime.sessionMark()
          session.addEventListener('abort', ended, { once: true })
          changed()
        }
        session.addEventListener('abort', ended, { once: true })
        return [
          a.store.subscribe(changed),
          policyFor(a).subscribe(changed),
          mutedAuthors(a).subscribe(changed),
          a.identities.subscribe(() => {
            bind()
            changed()
          }),
          () => off.forEach(stop => stop()),
          () => session.removeEventListener('abort', ended),
        ]
      })
      return () => stops.forEach(stop => stop())
    },
  }
}

export function feedRevision(readers: readonly FeedReader[]): Live<string> {
  return {
    get: () => readers.map(r => r.source.revision.get()).join(','),
    subscribe: changed => {
      const stops = readers.map(r => r.source.revision.subscribe(changed))
      return () => stops.forEach(stop => stop())
    },
  }
}
