import { createRoot } from 'react-dom/client'
import {
  AppRouterContext,
  type AppRouterInstance,
} from 'next/dist/shared/lib/app-router-context.shared-runtime'
import { ProfileButton, ProfileCard } from '../../../components/profile_card'
import { ProfileLinkPage } from '../../../components/profile_posts/linked_profile'
import { ContextMenu } from '../../../components/context_menu'
import { MediaLightbox } from '../../../components/media_lightbox'
import { PaletteHost } from '../../../components/palette'
import { MotionHost } from '../../../components/motion_host'
import { PhoneNavigation, PhoneYou } from '../../../components/phone_navigation'
import { ServerRail } from '../../../components/server_rail'
import { InboxButton } from '../../../components/inbox'
import { callSource } from '../helpers/call_source'
import SettingsMenu from '../../../components/settings_menu'
import { AccountProvider } from '../../client/react'
import { client } from '../../client/client'
import { ops } from '../../asks'
import { Button } from '../../../components/controls'
import { Row } from '../../../components/layout'
import { openPalette } from '../../palette_store'
import { rememberProfile, profileKey } from '../../profile'
import { socialAccess } from '../../profile_posts/social_access'
import { feedRequest } from '../../profile_posts/open_feed'
import { letterComposeIntent } from '../../letters/navigation'
import { Secret } from '../../secret'
import { loadPermissionRules } from '../../perms_load'
import { constant } from '../../place/live'
import type { Me, Profile, UserRef } from '../../types'

await loadPermissionRules()

const account = client.shown()
const guest = location.search === '?guest'
const linked = guest || location.search === '?public'
const owner = location.search === '?owner'
const server = location.search === '?member' ? 'pacific-coast-field-recordings' : null
const token = linked ? null : Secret.of('local-browser-test')
const viewer: Me = {
  username: 'sam',
  display_name: 'Sam Bell',
  avatar_kind: 'identicon',
  avatar_color: null,
  avatar_image: null,
  banner_color: null,
  bio: null,
  is_site_admin: false,
  appear_offline: false,
  password_kind: 'text',
  servers: [],
  servers_more: false,
  servers_cursor: null,
  dms: [],
  dms_more: false,
  dms_cursor: null,
  can_create_servers: false,
  delete_at: null,
  has_password: false,
  password_temporary: null,
}
const reader: UserRef = {
  username: 'mira',
  display_name: 'Mira Torres',
  avatar_kind: 'identicon',
  avatar_color: null,
  avatar_image: null,
}
const policy = {
  profile_posts: true,
  post_follows: true,
  public_posts: true,
  guest_posts: true,
  social_feed: true,
  post_search: true,
  post_rss: true,
  post_media: true,
  post_video: true,
  post_audio: true,
  post_bookmarks: true,
  post_favorites: true,
  post_notices: true,
  post_replies: true,
  social_ranking: true,
  recommendations: true,
}
const profile: Profile = {
  user: reader,
  bio: 'Field recordings, short films and notes from the Pacific coast.',
  banner_color: '#315a70',
  server_banner: null,
  server_bio: null,
  created_at: 1684756800,
  member: server
    ? {
        online: true,
        is_creator: false,
        is_admin: true,
        joined_at: 1716379200,
        perms: 0n,
        role_ids: [],
        roles: [],
        timeout: null,
        profile: null,
        profile_locked_until: null,
      }
    : null,
}
account.api.setToken(token)
account.store.setState(s => ({
  token,
  me: linked ? null : owner ? { ...viewer, ...reader, bio: profile.bio } : viewer,
  guest,
  signedOut: false,
  authExpired: false,
  settingsLoaded: true,
  policyPending: false,
  settings: { ...s.settings, ...policy, workspace_apps: true, guests_enabled: true },
  instanceHost: 'garden.test',
  anim: { ...s.anim, on: false },
}))
const mark = account.lifetime.sessionMark()
rememberProfile(profileKey(reader.username, server), profile, mark, mark)
if (!linked) Object.assign(socialAccess(account), constant(policy))
const compose = letterComposeIntent(account)
const request = feedRequest(account)
const record = () => {
  const { lettersOpen, feedOpen } = account.store.getState()
  document.body.dataset.destination = lettersOpen
    ? compose.get()
      ? 'compose'
      : 'letters'
    : feedOpen
      ? (request.get()?.section ?? 'feed')
      : 'home'
}
account.store.subscribe(record)
request.subscribe(record)
compose.subscribe(record)
account.api.call = (async (op: unknown) => {
  if (op === ops.profile) return profile
  if (op === ops.friendship) return { status: 'none' }
  if (op === ops.profile_posts_list) return { posts: [], following: false, next_before: null }
  throw new Error('Unavailable in this offline fixture.')
}) as typeof account.api.call

const navigation = location.search === '?navigation'
const rail = location.search === '?rail'
if (rail) account.store.setState({ me: { ...viewer, display_name: 'FieldRecordings'.repeat(3) } })
if (navigation) {
  account.store.setState({
    pings: { d2: { scope: 'd2', server: null, bulk: 3, bulkUntil: 10, ids: [] } },
  })
  await client.calls.request(callSource(account, 'dm'), () => {})
}
createRoot(
  document.body.appendChild(document.createElement(navigation || linked || rail ? 'div' : 'main'))
).render(
  <AccountProvider session={account}>
    {rail ? (
      <AppRouterContext.Provider value={{} as AppRouterInstance}>
        <div style={{ display: 'flex', height: '100dvh' }}>
          <ServerRail />
          <PhoneYou />
        </div>
      </AppRouterContext.Provider>
    ) : navigation ? (
      <div data-phone-shell>
        <PhoneNavigation id="phone" page="letters" show={() => {}} />
        <InboxButton />
        <textarea data-composer aria-label="Message" rows={1} cols={8} />
      </div>
    ) : linked ? (
      <>
        <MotionHost />
        <ProfileLinkPage author={reader.username} />
        <MediaLightbox />
        <ContextMenu />
      </>
    ) : (
      <>
        <MotionHost />
        <Row gap="md" wrap place="min-w-0" aria-label="Test controls">
          <ProfileButton user={reader} server={server}>
            Mira Torres
          </ProfileButton>
          <Button onClick={() => openPalette('', account)}>Commands</Button>
          <Button
            onClick={() =>
              account.store.getState().openDialog({ kind: 'settings', section: 'profile' })
            }
          >
            Settings
          </Button>
        </Row>
        <ProfileCard />
        <MediaLightbox />
        <ContextMenu />
        <PaletteHost />
        <SettingsMenu />
      </>
    )}
  </AccountProvider>
)
