'use client'
import { dmOpenBlock, dmWriteBlock, messageLimit } from '../lib/policy'
import { HostedProfileTabs, useHostedProfileAccess, type ProfileSection } from './profile_posts'
import { ProfileHero, ProfileBio } from './profile_hero'
import { ProfileModeration, ProfileShortcuts, ProfileMessage } from './profile_actions'
import { MemberRoles, MembershipDates } from './profile_card/membership'
import { ContactActions } from './profile_card/contact'
import { ask, asked, known as answered, ops } from '../lib/asks'
import { labelWith } from '../lib/names'
import { recorded } from '../lib/tried'
import { useNameLabels } from './name'
import { PersonalNote } from './personal_note'

import { useActorSuffix, useViewActor } from './view_actor'
import { useAccount, useStoreApi } from '../lib/client/react'
import { openMemberNotes } from '../lib/place/member_notes'
import { askKick, openBan, openTimeout } from '../lib/place/moderation'
import { HostedServer } from '../lib/place/place'

import { useEffect, useId, useMemo, useRef, useState, type ReactNode, type MouseEvent } from 'react'
import { Pencil, UserCheck, UserX } from 'lucide-react'
import { missing } from '../lib/api_errors'
import { Refreshed, useAccountRequest } from './loaded'
import { isHomeHost } from '../lib/qualified'
import { ProfileVoice } from './profile_voice'
import {
  memberState,
  myPerms,
  myRank,
  myRolePerms,
  type ProfileTarget,
  mayEditProfile,
  profilesShown,
  useStore,
} from '../lib/store'
import {
  HIDDEN_PROFILE,
  cachedProfile,
  canEditRoles,
  forgetProfile,
  freeRoles,
  heldRoles,
  joinedServer,
  profileActions,
  profileKey,
  rememberProfile,
  roleEditable,
  serverJoinLine,
  type ActionInput,
  type ProfileAction,
} from '../lib/profile'
import { lockState } from '../lib/profile_reset'
import { memberPerms, rolePerms } from '../lib/rules'
import { shownBanner, shownBio, shownUser } from '../lib/server_profile'
import { memberRank } from '../lib/hierarchy'
import { useShallow } from 'zustand/react/shallow'
import { limitsOf } from '../lib/instance_limits'
import { Perm, hasPerm, type Member, type Profile, type Role, type UserRef } from '../lib/types'
import { useLook } from './shown_user'
import { Button, ListRow, Pressable, type PressableProps } from './controls'
import { Row, Stack, Surface, Inset } from './layout'
import { Anchored, Dialog, useOwnServer } from './ui'
import { dmPlaceholder } from '../lib/display_name'
import { ProfileFriendButton } from './friends'
import { ProfileWall } from './fx/profile_wall'
import { useMemberTimeout } from './timeout_dialog'
import { WebhookProfile } from './webhooks'
import { isKeyedAuthor } from '../lib/webhooks'
import { time } from '../lib/platform/time'
import { restoreLayerFocus } from '../lib/layer_focus'

export { Badge, ProfileHandle } from './profile_hero'
export { cardDanger } from './profile_actions'

const anchors = new WeakMap<ReturnType<typeof useStoreApi>, Element>()

const openFrom = (
  store: ReturnType<typeof useStoreApi>,
  el: Element,
  user: UserRef,
  server: string | null,
  x: number,
  y: number
) => {
  const s = store.getState()
  if (s.profile?.user.username === user.username && anchors.get(store) === el) {
    s.closeProfile()
    return
  }
  anchors.set(store, el)
  s.openProfile(user, server, x, y)
}

// Keep pointer, keyboard anchoring and second-press dismissal identical for
// avatar triggers and labelled actions in a toolbar.
export function useProfileOpener() {
  const store = useStoreApi()
  return (e: MouseEvent<HTMLButtonElement>, user: UserRef, server: string | null) => {
    e.stopPropagation()
    const el = e.currentTarget
    if (e.detail === 0) {
      const r = el.getBoundingClientRect()
      openFrom(store, el, user, server, r.right, r.top)
    } else {
      openFrom(store, el, user, server, e.clientX, e.clientY)
    }
  }
}

// Opens the profile card of `user` (in `server`) beside it: at the press, or at its end when
// pressed with the keyboard; pressed again, it closes the card. `focusable={false}` leaves it out
// of the Tab order (an avatar beside a name that opens the same card).
export function ProfileButton<const S extends string = never>({
  user,
  server,
  focusable = true,
  onClick,
  ...rest
}: Omit<PressableProps<S>, 'tabIndex'> & {
  user: UserRef
  server: string | null
  focusable?: boolean
}) {
  const open = useProfileOpener()
  return (
    <Pressable
      {...rest}
      tabIndex={focusable ? undefined : -1}
      onClick={e => {
        onClick?.(e)
        open(e, user, server)
      }}
    />
  )
}

const asMember = (p: Profile): Member | null =>
  p.member && {
    ...p.user,
    is_admin: p.member.is_admin,
    is_creator: p.member.is_creator,
    online: p.member.online,
    perms: p.member.perms,
    role_ids: p.member.role_ids,
    profile: p.member.profile,
    joined_via: null,
    invited_by: null,
    timeout: p.member.timeout,
  }

export function ProfileCard() {
  const account = useAccount()
  const target = useStore(s => s.profile)
  if (!target) return null
  const { user, server, instance, x, y } = target
  const key = JSON.stringify([account.renderKey, instance, user.username, server, x, y])
  return <Card key={key} target={target} />
}

// What the lookup of a profile says: the profile, or that it is hidden from the viewer.
interface Seen {
  profile: Profile | null
  hidden: boolean
}

function Card({ target }: { target: ProfileTarget }) {
  const {
    store,
    lifetime: { sessionMark },
  } = useAccount()
  const { noteTimeout } = store.menu
  const { server, rev } = target
  const username = target.user.username
  const hook = isKeyedAuthor(username)
  const session = sessionMark()
  const known = useMemo<Seen>(
    () => ({
      profile: cachedProfile(profileKey(username, server), session),
      hidden: false,
    }),
    [username, server, session]
  )
  const load = useAccountRequest<Seen>(() => {
    if (hook) return answered(known)
    const key = profileKey(username, server)
    const at = sessionMark()
    return asked(
      ask.call(ops.profile, { path: { username }, query: { server } }),
      (p): Seen => {
        // What the card found is kept for the rest of the app.
        const mark = sessionMark()
        rememberProfile(key, p, at, mark)
        if (at !== mark) return { profile: p, hidden: false }
        const s = store.getState()
        if (server && s.servers[server]) s.rememberMember(server, username, asMember(p))
        if (server && p.member) noteTimeout(server, username, p.member.timeout)
        if (server && p.member) s.noteProfileLock(server, username, p.member.profile_locked_until)
        if (server && p.member) s.notePresence(server, username, p.member.online)
        store.setState(st =>
          st.profile?.user.username === username ? { profile: { ...st.profile, user: p.user } } : {}
        )
        return { profile: p, hidden: false }
      },
      (e: unknown): Seen => {
        if (!missing(e)) throw e
        if (at === sessionMark()) forgetProfile(key, at)
        return { profile: null, hidden: true }
      }
    )
  }, [username, server, rev, hook])
  return (
    <Refreshed load={load} known={known} what="this profile">
      {(seen, notice) => (
        <CardBody target={target} seen={seen} failed={load.status === 'failed'} notice={notice} />
      )}
    </Refreshed>
  )
}

function CardBody({
  target,
  seen: { profile, hidden },
  failed,
  notice,
}: {
  target: ProfileTarget
  seen: Seen
  // Whether the lookup was refused: what the card says of the member is then what the app held.
  failed: boolean
  notice: ReactNode
}) {
  const account = useAccount()
  const {
    store,
    lifetime: { inSession },
  } = account
  const { confirmTransfer, revokeAdminFor } = store.menu
  const { server, x, y } = target
  const username = target.user.username
  const close = useStore(s => s.closeProfile)
  const view = useStore(s => s.view)
  const dialog = useStore(s => s.activeDialog)
  const me = useStore(s => s.me)
  const messageMax = useStore(s => messageLimit(s, limitsOf(s.instance).message_chars))
  const noDm = useStore(s => dmWriteBlock(s, username) ?? dmOpenBlock(s, username))
  const guest = useStore(s => s.guest)
  const actor = useViewActor()
  const suffix = useActorSuffix(actor)
  const homeHost = useStore(s => s.instanceHost)
  const isBlocked = useStore(s => s.blocked[username] === true)
  const hook = isKeyedAuthor(username)
  const remote = isHomeHost(target.instance, homeHost) ? null : (target.instance as string)
  const live = useStore(s => (server ? memberState(s, server, username) : undefined))
  const serverRoles = useStore(s => (server ? s.servers[server]?.roles : undefined))
  const mine = useStore(s => (server ? myRolePerms(s, server) : 0n))
  const channelLocked = useStore(s =>
    server ? s.servers[server]?.role_limits?.channel_grants : undefined
  )
  const channelDenies = useStore(s =>
    server ? s.servers[server]?.role_limits?.channel_denies : undefined
  )
  const serverName = useStore(s =>
    server
      ? (s.servers[server]?.display_name ??
        s.me?.servers.find(x => x.name === server)?.display_name ??
        server)
      : null
  )
  const perms = useStore(s => (server ? myPerms(s, server) : 0n))
  const rank = useStore(useShallow(s => (server ? myRank(s, server) : undefined)))
  const ranked = useStore(s => (server ? s.servers[server]?.roles_order_confirmed === true : false))
  const timeout = useMemberTimeout(server, username)
  const titleId = useId()
  const [text, setText] = useState('')
  const [full, setFull] = useState<ProfileSection | null>(null)
  const opened = useRef({ view, dialog })
  const [opener] = useState(
    () => anchors.get(store) ?? (typeof document === 'undefined' ? null : document.activeElement)
  )
  useEffect(() => {
    if (view !== opened.current.view || dialog !== opened.current.dialog) close()
  }, [view, dialog, close])

  const self = me?.username === username
  const access = useHostedProfileAccess(username)
  const posts = !hook && !remote && !isBlocked && !hidden && !failed && !!profile && access.posts
  // If a shortcut loses access, reopening the tabs must never reopen the editor or a private feed.
  if (
    full &&
    full !== 'profile' &&
    (!posts || (full === 'new' && !access.compose) || (full === 'following' && !access.following))
  )
    setFull('profile')
  const user: UserRef = self && me ? me : (live ?? target.user)
  // In a server the card leads with the name and avatar the member set there.
  const look = useLook(server, username)
  const placed = shownUser(user, look)
  const named = look?.name != null
  const banner = shownBanner(placed, {
    banner_color: self ? me?.banner_color : profile?.banner_color,
    server_banner: profile?.server_banner,
  })
  const bio = shownBio(user, {
    bio: self ? me?.bio : profile?.bio,
    server_bio: profile?.server_bio,
  })
  const profiles = useStore(s => (server ? profilesShown(s, server) : false))
  const friend = useStore(s => s.friends.list.some(f => f.user.username === username))
  const editsProfile = useStore(s => (server ? mayEditProfile(s, server) : false))
  const lockedUntil = profile?.member?.profile_locked_until
  const ownServer = useOwnServer(server)
  const say = useNameLabels()
  const fetched = profile?.member ?? null
  const known = server === null || live !== undefined || profile !== null || hidden
  const member = server === null ? null : live !== undefined ? live : fetched
  const join = serverJoinLine(
    server,
    serverName,
    joinedServer(member !== null, profile, hidden || failed),
    fetched?.joined_at
  )
  const roles: Role[] = member
    ? serverRoles
      ? heldRoles(serverRoles, member.role_ids)
      : (fetched?.roles ?? [])
    : []
  const input: ActionInput = {
    signedIn: me !== null && !guest,
    self,
    siteAdmin: me?.is_site_admin ?? false,
    inServer: server !== null,
    perms,
    member: member && { is_admin: member.is_admin, perms: member.perms },
    targetPerms: memberPerms(member, serverRoles ?? fetched?.roles ?? []),
    channelLocked,
    channelDenies,
    targetRolePerms: rolePerms(member, serverRoles ?? fetched?.roles ?? []),
    myRolePerms: mine,
    timedOut: timeout !== null,
    profiles,
    profileLocked: lockState(lockedUntil, Math.floor(time().now() / 1000)).locked,
    rank,
    order:
      ranked && rank
        ? { mine: rank, theirs: memberRank(member, serverRoles ?? fetched?.roles ?? []) }
        : undefined,
  }
  const actions = known ? profileActions(input) : []
  const editRoles = known && canEditRoles(input) && serverRoles !== undefined
  const addable =
    editRoles && serverRoles && member
      ? freeRoles(serverRoles, member.role_ids).filter(r => roleEditable(input, r, false))
      : []
  const showRoles = member !== null && (roles.length > 0 || addable.length > 0)

  const run = (action: ProfileAction) => {
    const s = store.getState()
    if (action === 'site_ban') {
      close()
      s.openDialog({ kind: 'ban_confirm', username })
      return
    }
    if (!server) return
    switch (action) {
      case 'kick':
        close()
        askKick(HostedServer.open(account, server), username)
        return
      case 'server_ban':
        close()
        openBan(HostedServer.open(account, server), username)
        return
      case 'timeout':
        close()
        openTimeout(HostedServer.open(account, server), username, {
          username: user.username,
          display_name: user.display_name,
          avatar_kind: user.avatar_kind,
          avatar_color: user.avatar_color,
          avatar_image: user.avatar_image,
        })
        return
      case 'untimeout':
        void s.removeTimeout(server, username)
        return
      case 'profile_reset':
        close()
        s.openDialog({
          kind: 'profile_reset',
          server,
          user: {
            username: user.username,
            display_name: user.display_name,
            avatar_kind: user.avatar_kind,
            avatar_color: user.avatar_color,
            avatar_image: user.avatar_image,
          },
        })
        return
      case 'profile_unlock':
        void s.unlockMemberProfile(server, username)
        return
      case 'promote':
        void s.grantAdmin(server, username)
        return
      case 'revoke':
        if (self) close()
        revokeAdminFor(server, username)
        return
      case 'transfer':
        close()
        confirmTransfer(server, username)
        return
    }
  }

  const roleChange = (role: Role, assign: boolean) => {
    if (!server) return
    const s = store.getState()
    const done = assign
      ? s.assignRole(server, role.id, username)
      : s.unassignRole(server, role.id, username)
    void done
      .then(inSession(() => store.getState().refreshMember(server, username)))
      .then(tried => tried && recorded('member refresh')(tried))
  }

  const send = () => {
    if (noDm) return
    close()
    void store.getState().messageUser(username, text)
  }

  const notes = (warning: boolean) => {
    if (!server) return
    close()
    openMemberNotes(HostedServer.open(account, server), username, warning)
  }
  const canNote = known && input.signedIn && server && member && !self && hasPerm(perms, Perm.Kick)
  const contact = input.signedIn && !self
  const membership = !hidden || (member && (timeout || join || showRoles))
  const body = (sheet: boolean) =>
    hook ? (
      <WebhookProfile user={target.user} sheet={sheet} titleId={titleId} />
    ) : (
      <Stack gap={full ? 'lg' : 'md'}>
        <ProfileHero
          titleId={titleId}
          user={user}
          placed={placed}
          server={server}
          member={member}
          named={named}
          self={self}
          banner={banner}
          remote={remote}
          actor={actor}
          full={!!full}
          sheet={sheet}
          close={close}
        />
        <Inset
          pad={full ? 'md' : 'lg'}
          inset={sheet ? 'sides' : 'open-top'}
          gap={full ? 'lg' : 'md'}
        >
          {notice}
          {hidden && (
            <p role="status" className="text-sm text-on-surface-variant">
              {HIDDEN_PROFILE}
            </p>
          )}
          {contact &&
            (isBlocked ? (
              <p role="status" className="text-sm text-on-surface-variant">
                You blocked this user.
              </p>
            ) : (
              <ContactActions
                username={username}
                server={server}
                follow={posts && access.follow}
                local={!remote && !hidden && !failed && profile?.user.username === username}
                blocked={noDm}
                close={close}
              >
                <ProfileMessage
                  placeholder={labelWith`${dmPlaceholder(user, say)}${suffix}`}
                  blocked={noDm}
                  limit={messageMax}
                  text={text}
                  setText={setText}
                  send={send}
                />
              </ContactActions>
            ))}
          {bio && !hidden && !full && <ProfileBio bio={bio} full={false} self={self} />}
          {!full && <ProfileShortcuts posts={posts} compose={access.compose} open={setFull} />}
          {contact && !isBlocked && !remote && <ProfileFriendButton user={user} onDone={close} />}
          {self && (input.signedIn || (server && editsProfile)) && (
            <Row gap="sm" wrap>
              {input.signedIn && (
                <Button
                  variant="tonal"
                  icon={Pencil}
                  size="md"
                  place="min-w-0 max-w-full grow"
                  onClick={() => {
                    close()
                    store.getState().openDialog({ kind: 'settings' })
                  }}
                >
                  Edit profile
                </Button>
              )}
              {server && editsProfile && (
                <Button
                  size="md"
                  place="min-w-0 max-w-full grow"
                  onClick={() => {
                    close()
                    store.getState().openDialog({ kind: 'server_profile', server })
                  }}
                >
                  Edit server profile
                </Button>
              )}
            </Row>
          )}
          {full && ((!hidden && bio) || (self && input.signedIn)) && (
            <Stack as="section" gap="xs">
              <Row gap="xs" wrap justify="between">
                <h4 className="font-semibold text-on-surface">About</h4>
                {self && input.signedIn && (
                  <Button
                    onClick={() => {
                      close()
                      store.getState().openDialog({ kind: 'settings', focus: 'bio' })
                    }}
                  >
                    {bio ? 'Edit description' : 'Add a description'}
                  </Button>
                )}
              </Row>
              {!hidden && bio && <ProfileBio bio={bio} full self={self} />}
            </Stack>
          )}
          {membership && (
            <Surface as="section" aria-label="Membership" tone="low" radius="lg" pad="md" gap="md">
              <MembershipDates
                hidden={hidden}
                created={profile?.created_at}
                timeout={timeout}
                join={join}
                ownServer={ownServer}
              />
              {server && !remote && !hidden && (
                <ProfileVoice
                  place={HostedServer.open(account, server)}
                  who={username}
                  close={close}
                />
              )}
              {showRoles && (
                <MemberRoles
                  roles={roles}
                  ownServer={ownServer}
                  edit={editRoles ? input : null}
                  addable={addable}
                  compact={!full}
                  change={roleChange}
                />
              )}
            </Surface>
          )}
          {full && <PersonalNote person={username} />}
          {(canNote || actions.length > 0 || (contact && !remote)) && (
            <Inset
              as="section"
              aria-label="Safety and moderation"
              border="top"
              pad="sm"
              inset="ends"
            >
              <ProfileModeration
                actions={actions}
                timedOut={!!timeout}
                notes={canNote ? () => notes(false) : undefined}
                warn={server && actions.includes('kick') ? () => notes(true) : undefined}
                run={run}
              />
              {contact && !remote && (
                <ListRow
                  onClick={() => {
                    const s = store.getState()
                    if (isBlocked) void s.unblockUser(username, user.display_name)
                    else {
                      close()
                      s.askBlock(user)
                    }
                  }}
                  tone={isBlocked ? 'plain' : 'danger'}
                  icon={isBlocked ? UserCheck : UserX}
                  label={isBlocked ? 'Unblock' : 'Block'}
                  wrap
                />
              )}
            </Inset>
          )}
          <ProfileWall
            createdAt={!hidden && profile ? profile.created_at : null}
            joinedAt={!hidden && member ? (fetched?.joined_at ?? null) : null}
            friend={friend}
          />
        </Inset>
      </Stack>
    )

  if (full)
    return (
      <FullProfile
        user={user}
        server={server}
        initial={full}
        posts={posts}
        access={access}
        opener={opener}
        close={close}
      >
        {body(true)}
      </FullProfile>
    )
  const from = anchors.get(store)
  return (
    <Anchored
      anchor={{ point: { x, y }, from: from && from instanceof HTMLElement ? from : null }}
      size="profile"
      sheetOn="touch"
      raised
      grip={false}
      scroll
      isolated
      labelledBy={titleId}
      onClose={close}
    >
      {body}
    </Anchored>
  )
}

export function FullProfile({
  user,
  server,
  initial,
  posts,
  access,
  opener,
  close,
  children,
}: {
  user: UserRef
  server: string | null
  initial: ProfileSection
  posts: boolean
  access?: ReturnType<typeof useHostedProfileAccess>
  opener: Element | null
  close: () => void
  children: ReactNode
}) {
  // The full dialog replaces its opener in the popover. Fall back to the
  // original profile trigger after the new active layer has settled.
  useEffect(() => {
    if (!opener) return
    return () => queueMicrotask(() => restoreLayerFocus(opener, true))
  }, [opener])
  return (
    <Dialog title="Profile" size="lg" full onClose={close}>
      {posts ? (
        <HostedProfileTabs user={user} server={server} initial={initial} access={access}>
          {children}
        </HostedProfileTabs>
      ) : (
        children
      )}
    </Dialog>
  )
}
