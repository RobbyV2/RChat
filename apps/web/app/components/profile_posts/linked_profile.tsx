'use client'

import { LogIn } from 'lucide-react'
import { statusOf } from '../../lib/api_errors'
import { ask, asked, ops, signedInTo } from '../../lib/asks'
import { routeOwnerFor } from '../../lib/client/account_paths'
import { useAccount, useStore } from '../../lib/client/react'
import { personName } from '../../lib/names'
import { shownUser } from '../../lib/people'
import { bannerColor, HIDDEN_PROFILE } from '../../lib/profile'
import { profilePath } from '../../lib/profile_posts/links'
import type { Profile } from '../../lib/types'
import { loginHref } from '../../login/account_login'
import { ButtonLink } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountSource, useRefreshOn } from '../loaded'
import { Name } from '../name'
import { PictureMenu } from '../picture_menu'
import { ProfileBanner } from '../profile_banner'
import { ProfileBio, ProfileHandle } from '../profile_hero'
import { HostedProfileTabs } from '../profile_posts'
import { Dialog, LinkPage } from '../ui'
import { UserAvatar } from '../user_avatar'

// A permalink supplies a name, never a trusted identity. An inaccessible
// profile must also replace the previous result when access changes.
export function profileRequest(username: string, signal: AbortSignal) {
  return asked(
    ask.call(ops.profile, { path: { username }, query: { server: null }, signal }),
    profile => (profile.user.username === username ? profile : null),
    error => {
      const status = statusOf(error)
      if (status === 401 || status === 403 || status === 404) return null
      throw error
    }
  )
}

export function ProfileDetails({ profile }: { profile: Profile }) {
  const account = useAccount()
  const own = useStore(s => s.me?.username === profile.user.username)
  const person = shownUser(profile.user, null)
  return (
    <HostedProfileTabs user={profile.user} server={null} initial="profile">
      <Stack gap="md">
        <ProfileBanner
          background={bannerColor(person, profile.banner_color)}
          size="lg"
          rounded
          profile={person.username}
        />
        <Row as="header" gap="md" wrap>
          <PictureMenu subject={{ kind: 'user', user: profile.user, server: null, linked: true }}>
            <UserAvatar person={person} size={56} covered animate />
          </PictureMenu>
          <Stack gap="2xs" place="min-w-0 grow basis-40">
            <Name
              as="h2"
              dir="auto"
              of={personName(person)}
              look="text-xl font-semibold wrap-anywhere"
            />
            <ProfileHandle user={person} remote={account.conn.host} />
          </Stack>
        </Row>
        {profile.bio && <ProfileBio bio={profile.bio} full self={own} />}
      </Stack>
    </HostedProfileTabs>
  )
}

function VisibleProfile({ author }: { author: string }) {
  const grants = useStore(s => s.guestGrants)
  const viewer = useStore(s => s.me?.username)
  const [load, request] = useAccountSource(
    signal => profileRequest(author, signal),
    [author, viewer, grants],
    { everyMs: 60_000 }
  )
  useRefreshOn(request, { front: true })
  return (
    <Loaded load={load} what="this profile">
      {profile =>
        profile ? <ProfileDetails profile={profile} /> : <p role="status">{HIDDEN_PROFILE}</p>
      }
    </Loaded>
  )
}

export function LinkedProfile({ author }: { author: string }) {
  const account = useAccount()
  const hidden = useStore(
    s =>
      s.signedOut ||
      s.authExpired ||
      s.blocked[author] === true ||
      (!s.me &&
        (!s.settings.guests_enabled ||
          !!s.token ||
          signedInTo(account) ||
          typeof account.credentialTarget === 'string'))
  )
  return hidden ? <p role="status">{HIDDEN_PROFILE}</p> : <VisibleProfile author={author} />
}

export function ProfileLinkPage({ author }: { author: string }) {
  const account = useAccount()
  const ready = useStore(s => !!s.me || s.guest)
  const close = useStore(s => s.closeProfilePost)
  if (ready)
    return (
      <Dialog title="Profile" size="lg" full onClose={close}>
        <LinkedProfile author={author} />
      </Dialog>
    )
  return (
    <LinkPage closeTitle="Close profile" onClose={close}>
      <Surface radius="xl" pad="lg" gap="lg" place="w-full min-w-0 max-w-2xl">
        <Row as="header" gap="sm" justify="between" wrap>
          <h1 className="min-w-0 text-xl font-semibold wrap-anywhere">Profile</h1>
          <ButtonLink
            icon={LogIn}
            variant="tonal"
            size="md"
            place="min-w-0 max-w-full"
            href={loginHref(profilePath(author), routeOwnerFor(account))}
          >
            Sign in to RChat
          </ButtonLink>
        </Row>
        <LinkedProfile author={author} />
      </Surface>
    </LinkPage>
  )
}
