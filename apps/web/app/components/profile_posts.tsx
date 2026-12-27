'use client'

import { useId, useMemo, type ComponentProps, type ReactNode } from 'react'
import { LogIn } from 'lucide-react'
import { useShallow } from 'zustand/react/shallow'
import { signedInTo } from '../lib/asks'
import { useAccount, useStore } from '../lib/client/react'
import { personName } from '../lib/names'
import { shownUser } from '../lib/people'
import { profileEditBlock, siteDefaults } from '../lib/policy'
import { hostedPosts } from '../lib/profile_posts/hosted'
import { profilePostPath, type ProfilePostTarget } from '../lib/profile_posts/links'
import { useSocialAccess } from '../lib/profile_posts/social_access'
import { routeOwnerFor } from '../lib/client/account_paths'
import { loginHref } from '../login/account_login'
import type { UserRef } from '../lib/types'
import { ButtonLink } from './controls'
import { Name } from './name'
import { Dialog, LinkPage } from './ui'
import { Row, Surface } from './layout'
import { PostList } from './profile_posts/list'
import { PeerPostView } from './profile_posts/peer'
import type { OpenAuthor } from './profile_posts/post'
import { ProfileTabs, type ProfileSection } from './profile_posts/tabs'

export type { ProfileSection }

// The popover shortcuts and the expanded tabs use the same live account policy.
// Anonymous readers have no account policy and may never take an owner action.
export function useHostedProfileAccess(author: string) {
  const account = useAccount()
  const policy = useSocialAccess()
  return useStore(
    useShallow(s => {
      const anonymous = s.guest || !s.me
      const site = siteDefaults(s)
      const reader = anonymous
        ? !s.token &&
          !signedInTo(account) &&
          typeof account.credentialTarget !== 'string' &&
          site.guests_enabled &&
          site.guest_posts === true &&
          site.public_posts === true
        : policy?.profile_posts === true
      const posts =
        reader &&
        s.settingsLoaded &&
        site.profile_posts === true &&
        !s.signedOut &&
        !s.authExpired &&
        s.blocked[author] !== true
      const own = posts && !anonymous && s.me?.username === author
      return {
        posts,
        follow: posts && !anonymous && !own && policy?.post_follows === true,
        following: own && policy?.social_feed === true && policy.post_follows === true,
        compose: own && !profileEditBlock(s),
      }
    })
  )
}

function useHostedPosts(server: string | null) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const scope = useStore(useShallow(s => [s.guest, s.me?.username, s.blocked, s.guestGrants]))
  return useMemo(() => hostedPosts(account, server), [account, session, server, scope])
}

function useOpenProfile(close?: () => void): OpenAuthor {
  const account = useAccount()
  const open: OpenAuthor = (post, anchor) => {
    if (
      post.user?.username !== post.author ||
      account.store.getState().blocked[post.author] === true
    )
      return
    const point = anchor.getBoundingClientRect()
    close?.()
    account.store.getState().openProfile(post.user, null, point.right, point.top)
  }
  return account.lifetime.inSession(open)
}

// Linked profiles have no popover to subscribe on their behalf.
function LinkedTabs(props: ComponentProps<typeof ProfileTabs>) {
  const access = useHostedProfileAccess(props.author)
  return <ProfileTabs {...props} access={access} />
}

export function HostedProfileTabs({
  user,
  server,
  initial,
  access,
  children,
}: {
  user: UserRef
  server: string | null
  initial: ProfileSection
  access?: ReturnType<typeof useHostedProfileAccess>
  children: ReactNode
}) {
  const account = useAccount()
  const source = useHostedPosts(server)
  const Tabs = access ? ProfileTabs : LinkedTabs
  return (
    <Tabs
      key={JSON.stringify([account.renderKey, server])}
      initial={initial}
      author={user.username}
      name={
        <Name
          of={personName(shownUser(user, null))}
          withUsername
          fit="line"
          place="block min-w-0 max-w-full"
        />
      }
      source={source}
      access={access}
      open={useOpenProfile()}
    >
      {children}
    </Tabs>
  )
}

// This route does not start or persist a guest session. The server still
// applies its guest, profile and audience rules to the individual post.
export function PublicPostPage({ target }: { target: ProfilePostTarget }) {
  const account = useAccount()
  const title = useId()
  const href =
    target.kind === 'hosted' ? loginHref(profilePostPath(target), routeOwnerFor(account)) : null
  return (
    <LinkPage closeTitle="Close post" onClose={account.store.getState().closeProfilePost}>
      <Surface
        as="section"
        aria-labelledby={title}
        radius="xl"
        pad="lg"
        gap="lg"
        place="w-full max-w-2xl"
      >
        <Row as="header" gap="sm" justify="between" wrap>
          <h1 id={title} className="min-w-0 text-xl font-semibold wrap-anywhere">
            Profile post
          </h1>
          {href && (
            <ButtonLink
              href={href}
              icon={LogIn}
              variant="tonal"
              size="md"
              place="min-w-0 max-w-full"
            >
              Sign in to RChat
            </ButtonLink>
          )}
        </Row>
        {href ? (
          <HostedPost target={target} publicOnly />
        ) : (
          <p role="status">Open this post with your P2P identity.</p>
        )}
      </Surface>
    </LinkPage>
  )
}

interface DirectProps {
  target: ProfilePostTarget
  onClose: () => void
}

function HostedPost({
  target,
  onClose,
  publicOnly,
}: {
  target: ProfilePostTarget
  onClose?: () => void
  publicOnly?: boolean
}) {
  const source = useHostedPosts(null)
  const access = useHostedProfileAccess(target.author)
  const open = useOpenProfile(onClose)
  if (!access.posts || (publicOnly && source.viewer))
    return <p role="status">This post is unavailable.</p>
  return (
    <PostList
      key={JSON.stringify([source.viewer, target.author, target.id])}
      source={source}
      view={target}
      open={open}
    />
  )
}

export function ProfilePostDialog({ target, onClose }: DirectProps) {
  const account = useAccount()
  return (
    <Dialog
      key={JSON.stringify([account.renderKey, account.id, target.kind, target.author, target.id])}
      title={target.kind === 'peer' ? 'P2P profile post' : 'Profile post'}
      onClose={onClose}
      size="lg"
      full
    >
      {target.kind === 'peer' ? (
        <PeerPostView target={target} onClose={onClose} />
      ) : (
        <HostedPost target={target} onClose={onClose} />
      )}
    </Dialog>
  )
}
