'use client'
import { joinBlock } from '../lib/policy'
import { JoinHere } from './remote/servers'
import { tooltipText } from '../lib/controls'

import { shallow } from 'zustand/shallow'
import { asAccount } from '../lib/people'
import {
  handleName,
  instanceAddress,
  instanceName,
  labelWith,
  personName,
  serverCalled,
} from '../lib/names'
import { Name, useNameLabels } from './name'
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
  type Ref,
  type RefObject,
  type SyntheticEvent,
} from 'react'
import { createPortal } from 'react-dom'
import { useRouter } from 'next/navigation'
import { ExternalLink, Globe, Hash, Link2Off, Lock, Paperclip } from 'lucide-react'
import { background, refusalOf } from '../lib/api_errors'
import { inviteAccount, type InviteAccess } from '../lib/remote_invite'
import { accountPath, serverPath, viewPath } from '../lib/view'
import type { AccountSession } from '../lib/client/session'
import { watchHostedPolicy } from '../lib/client/hosted_policy'
import {
  knownLinkOrigin,
  routeInstanceLink,
  linkChoice,
  heldLinkSession,
} from '../lib/client/instance_links'
import { client } from '../lib/client/client'
import { createSavedSession } from '../lib/client/saved_session'
import { switcherSession } from '../lib/client/switch_actor'
import { routeOwnerFor } from '../lib/client/account_paths'
import { useAccount } from '../lib/client/react'
import type { InstanceConnection } from '../lib/instances'
import { useForwardAccess } from '../lib/forward_access'
import { carriedTarget } from '../lib/forward_viewing'
import { errorText, useStore, type Nav } from '../lib/store'
import {
  autoStep,
  hostParts,
  previewParts,
  remoteInviteUrl,
  refreshDelay,
  remoteKey,
  sharedByCode,
  stashInvite,
  targetPath,
  inviteUrl,
  type RemoteInvite,
} from '../lib/invite'
import { INVITES_PAUSED } from '../lib/invite_rules'
import { channelTarget } from '../lib/viewing'
import { hostOf, normalizeHost } from '../lib/qualified'
import { deniedAccess, needsPassword } from '../lib/join_flow'
import { absoluteTime, countdown, tickMs, useNow, usesLeftText } from '../lib/passwords'
import { plainStamps } from '../lib/timestamps'
import { serverInitial } from '../lib/rules'
import { joinNeeds } from '../lib/joining'
import type { Invite, InviteStatus, Message } from '../lib/types'
import { ServerGlyph } from './server_rail'
import { openMessageLink } from '../lib/link_open'
import { AboutLine } from './server_about'
import { InviteBlocks } from './server_browser/blocks'
import { aboutText } from '../lib/server_about'
import { Button, TextField } from './controls'
import { Row, Stack, Surface } from './layout'
import { Dialog, FieldError, LinkPage, useOwn, DialogActions } from './ui'
import { SpoilerLine } from './replies'
import { PreviewFilename, RevealChannelPreview } from './preview_reveal'
import { InstanceChip } from './instance_badge'
import { HostNotice, useHostStatus } from './host_chip'
import { supportsLookup, viaHome } from '../lib/fed/lookup'
import { FedPicture } from './fed_picture'
import { UserAvatar } from './user_avatar'
import { ProfileButton } from './profile_card'
import { time } from '../lib/platform/time'
import type { Load } from '../lib/load'
import {
  INVITE_FRESH,
  INVITE_TTL,
  afterRefusal,
  fetchInvite,
  fetchPreview,
  fetchRemoteInvite,
  tryInvitePassword,
  type InviteView,
  type PreviewAsk,
  type PreviewChange,
  type RemoteView,
} from '../lib/invite_load'
import { Loaded, useAccountWork, useRequest } from './loaded'
import { ErrorNotice } from './notices'
import { FUNCTIONAL } from '../lib/motion/functional'

type InviteVariant = 'embed' | 'page'

function useVisible(ref: RefObject<HTMLElement | null>, always: boolean, waitForView = false) {
  const [visible, setVisible] = useState(
    () => always || !waitForView || typeof IntersectionObserver === 'undefined'
  )
  useEffect(() => {
    const el = ref.current
    if (always || !el || typeof IntersectionObserver === 'undefined') return
    const io = new IntersectionObserver(entries => {
      const last = entries.at(-1)
      if (last) setVisible(last.isIntersecting)
    })
    io.observe(el)
    return () => io.disconnect()
  }, [ref, always])
  return always || visible
}

function useSettledVersion(version: number, visible: boolean) {
  const [settled, setSettled] = useState(version)
  const stale = useRef<{ since: number; bump: number } | null>(null)
  const fetchedAt = useRef(0)
  useEffect(() => {
    const now = time().now()
    stale.current = { since: stale.current?.since ?? now, bump: now }
  }, [version])
  useEffect(() => {
    const due = stale.current
    if (version === settled) stale.current = null
    if (version === settled || !visible || !due) return
    const timer = time().after(
      refreshDelay(due.since, due.bump, fetchedAt.current, time().now()),
      () => {
        stale.current = null
        fetchedAt.current = time().now()
        setSettled(version)
      }
    )
    return () => timer()
  }, [version, settled, visible])
  return settled
}

// The invite as a load, asked again when the instance says it changed (while the card is on
// screen) and by `reload`.
function useInviteLoad(
  server: string,
  password: string | null,
  code: string | null,
  root: RefObject<HTMLElement | null>,
  always: boolean
): [Load<InviteView>, () => void] {
  const owner = useAccount()
  const { watchInvites, inviteVersion } = owner.inviteUpdates
  const viewer = useStore(s => s.me?.username ?? '')
  const epoch = useStore(s => s.channelLabelEpoch)
  const scope = `${owner.renderKey}\n${owner.conn.origin}\n${epoch}\n${viewer}`
  const key = code ? `${scope}\n\n\n${code}` : `${scope}\n${server}\n${password ?? ''}`
  const [named, setNamed] = useState('')
  const watched = code ? named : server
  const bumped = useSyncExternalStore(
    watchInvites,
    () => inviteVersion(watched),
    () => 0
  )
  const visible = useVisible(root, always)
  const version = useSettledVersion(bumped, visible)
  const asked = useRef({ version, maxAge: INVITE_TTL })
  const shown = useRef<{ key: string; view: InviteView } | null>(null)
  const last = useRef<{ source: unknown; version: number } | null>(null)
  useEffect(() => {
    asked.current.version = version
  }, [version])
  const [load, source] = useAccountWork<InviteView>(() => {
    const maxAge = asked.current.maxAge
    asked.current.maxAge = INVITE_TTL
    return fetchInvite(
      owner,
      { key: `${key}\n${asked.current.version}`, server, password, code },
      maxAge
    )
      .then(
        (invite): InviteView => {
          if (code) setNamed(invite.server.name)
          return { kind: 'here', invite }
        },
        (error: unknown) =>
          afterRefusal(shown.current?.key === key ? shown.current.view : null, error, !!code)
      )
      .then(view => {
        shown.current = { key, view }
        return view
      })
  }, [key])
  useEffect(() => {
    const before = last.current
    last.current = { source, version }
    if (before && before.source === source && before.version !== version) source.refresh()
  }, [source, version])
  const reload = useCallback(() => {
    asked.current.maxAge = INVITE_FRESH
    source.refresh()
  }, [source])
  return [load, reload]
}

const pins = new Map<HTMLElement, { ro: ResizeObserver; heights: Map<Element, number> }>()

const pinBottom = (list: HTMLElement, el: HTMLElement) => {
  const group = pins.get(list) ?? {
    heights: new Map<Element, number>(),
    ro: new ResizeObserver(entries => {
      let grew = 0
      for (const { target } of entries) {
        const height = target instanceof HTMLElement ? target.offsetHeight : 0
        grew += Math.max(0, height - (group.heights.get(target) ?? height))
        group.heights.set(target, height)
      }
      const gap = list.scrollHeight - list.scrollTop - list.clientHeight
      if (grew > 0 && gap - grew < 60) list.scrollTop = list.scrollHeight
    }),
  }
  pins.set(list, group)
  group.heights.set(el, el.offsetHeight)
  group.ro.observe(el)
  return () => {
    group.ro.unobserve(el)
    group.heights.delete(el)
    if (group.heights.size > 0) return
    group.ro.disconnect()
    pins.delete(list)
  }
}

function useKeepBottom(ref: RefObject<HTMLElement | null>, active: boolean) {
  useEffect(() => {
    const el = ref.current
    const list = el?.closest<HTMLElement>('.overflow-y-auto')
    if (!active || !el || !list) return
    return pinBottom(list, el)
  }, [ref, active])
}

const stop = (e: SyntheticEvent) => e.stopPropagation()
const isolate = {
  onClick: stop,
  onContextMenu: stop,
  onPointerDown: stop,
  onTouchStart: stop,
  onTouchMove: stop,
  onTouchEnd: stop,
  onTouchCancel: stop,
}

function PasswordDialog({
  name,
  initialError,
  onSubmit,
  onClose,
  unlock = false,
}: {
  name: string
  initialError: string | null
  onSubmit: (password: string) => Promise<string | null>
  onClose: () => void
  unlock?: boolean
}) {
  const [password, setPassword] = useState('')
  const [error, setError] = useState(initialError)
  const [busy, setBusy] = useState(false)
  return createPortal(
    <div {...isolate}>
      <Dialog title="Server password" onClose={onClose}>
        <Stack
          as="form"
          gap="lg"
          onSubmit={async e => {
            e.preventDefault()
            const pw = password.trim()
            if (!pw || busy) return
            setBusy(true)
            setError(null)
            const failed = await onSubmit(pw)
            setBusy(false)
            if (failed) setError(failed)
          }}
        >
          <p className="text-sm text-on-surface-variant">
            {unlock ? (
              <>
                Enter the password for{' '}
                <Name of={serverCalled(name)} look="font-medium text-on-surface" /> to view this
                invite.
              </>
            ) : (
              <>
                <Name of={serverCalled(name)} look="font-medium text-on-surface" /> is password
                protected. Enter its password to join.
              </>
            )}
          </p>
          <Stack gap="none">
            <TextField
              autoFocus
              type="password"
              value={password}
              onChange={e => setPassword(e.target.value)}
              placeholder="Server password"
              aria-invalid={error !== null}
              named="outside"
            />
            <FieldError message={error} />
          </Stack>
          <DialogActions onCancel={onClose} size="md">
            <Button type="submit" variant="filled" size="md" disabled={busy || !password.trim()}>
              {unlock ? (busy ? 'Checking…' : 'Continue') : busy ? 'Joining…' : 'Join'}
            </Button>
          </DialogActions>
        </Stack>
      </Dialog>
    </div>,
    document.body
  )
}

const pageTile = 'size-14 rounded-2xl sm:size-16'

function Tile({ big, children, tone }: { big: boolean; children: ReactNode; tone: string }) {
  return (
    <span
      className={`flex shrink-0 items-center justify-center overflow-hidden font-semibold ${tone} ${
        big ? `${pageTile} text-3xl` : 'size-12 rounded-2xl text-lg'
      }`}
    >
      {children}
    </span>
  )
}

function ServerTile({
  name,
  displayName,
  big,
  look,
}: {
  name: string
  displayName: string
  big: boolean
  look: { icon_kind?: string | null; icon_image?: string | null; banner_color?: string | null }
}) {
  return (
    <Tile
      big={big}
      tone={
        name === 'rchat'
          ? 'bg-surface-container-highest'
          : 'bg-primary-container text-on-primary-container'
      }
    >
      <ServerGlyph name={name} displayName={displayName} look={look} animate />
    </Tile>
  )
}

function InviteSummary({ invite, center = false }: { invite: Invite; center?: boolean }) {
  const description = aboutText(invite.server.description)
  if (invite.card !== undefined)
    return <InviteBlocks layout={invite.card} description={description} />
  return (
    <>
      <AboutLine text={description} center={center} />
      <Counts invite={invite} center={center} />
    </>
  )
}

function Counts({ invite, center }: { invite: Invite; center: boolean }) {
  const { online_count, member_count } = invite
  return (
    <Row gap="md" lineGap="3xs" wrap justify={center ? 'center' : 'start'} text="xs" ink="muted">
      <Row as="span" gap="xs">
        <span className="size-2 rounded-full bg-status-green" />
        {online_count} Online
      </Row>
      <Row as="span" gap="xs">
        <span className="size-2 rounded-full bg-outline" />
        {member_count} {member_count === 1 ? 'Member' : 'Members'}
      </Row>
    </Row>
  )
}

// Where the link lands and who made it, when the card says.
function Invited({ invite, center }: { invite: Invite; center: boolean }) {
  const { channel, inviter } = invite
  if (!channel && !inviter) return null
  return (
    <Stack gap="3xs" align={center ? 'center' : 'start'} data-invited>
      {channel && (
        <span className="text-xs text-on-surface-variant">
          Invited to #{channel.name}
          {channel.sensitive ? ' (sensitive)' : ''}
        </span>
      )}
      {inviter && (
        <span className="text-xs text-on-surface-variant">
          Invited by <Name of={personName(asAccount(inviter, 'invite'))} look="text-xs" />
        </span>
      )}
    </Stack>
  )
}

function TicketNote({ invite, now, center }: { invite: Invite; now: number; center: boolean }) {
  const { password_expires_at: ends, password_uses_left: left } = invite
  if (ends === null && left === null) return null
  return (
    <Row
      as="p"
      gap="sm"
      wrap
      align="stretch"
      justify={center ? 'center' : 'start'}
      text="xs"
      ink="muted"
    >
      {ends !== null && <span {...tooltipText(absoluteTime(ends))}>{countdown(ends, now)}</span>}
      {ends !== null && left !== null && <span aria-hidden>·</span>}
      {left !== null && <span>{usesLeftText(left)}</span>}
    </Row>
  )
}

export function PreviewLine({
  message,
  big,
  host,
  server,
  remote,
}: {
  message: Message
  big: boolean
  host?: string
  server?: string
  // Another instance's preview: only the label a copy carries can decide.
  remote?: InstanceConnection
}) {
  const say = useNameLabels()
  const account = useStore(s => s.me?.username ?? null)
  const { useViewing, canView } = useAccount().viewing
  useViewing(s => s.revision)
  const copy = useForwardAccess(remote ? null : message, { server })
  const carried =
    remote && server && message.forward
      ? carriedTarget(message.forward, account, server, remote)
      : null
  const hidden = remote ? !!carried && !canView(carried) : copy.access !== 'open'
  const reveal = remote ? carried : copy.target
  const { author, content, media } = message
  const own = useOwn(host || message.webhook ? null : author.username)
  const parts = previewParts(plainStamps(content))
  return (
    <Row gap="sm" align="start">
      <UserAvatar person={asAccount(author, 'invite')} size={big ? 24 : 18} />
      <p
        className={`min-w-0 flex-1 text-left break-words ${
          big ? 'line-clamp-2 text-sm' : 'truncate text-xs leading-4.5'
        }`}
      >
        {host ? (
          <Name
            of={personName(asAccount(author, 'invite'))}
            withUsername
            titled={labelWith`${say(handleName(author.username.endsWith('@' + host) ? author.username.slice(0, -host.length - 1) : author.username))}@${say(instanceAddress(normalizeHost(host)))}`}
            look="font-medium text-on-surface"
          />
        ) : (
          <ProfileButton user={author} server={null} inline>
            <Name
              of={personName(asAccount(author, 'invite'))}
              withUsername
              link
              look="font-medium text-on-surface"
            />
          </ProfileButton>
        )}{' '}
        <span className="text-on-surface-variant">
          {hidden ? (
            <>
              <span className="italic">Forwarded message</span>{' '}
              {reveal && <RevealChannelPreview target={reveal} />}
            </>
          ) : (
            <SpoilerLine parts={parts} own={own && !message.forward} />
          )}
          {!hidden && media !== null && (
            <Row as="span" gap="3xs" look="align-middle" place="inline-flex">
              <Paperclip size={big ? 13 : 11} />
              <PreviewFilename
                key={media.id}
                name={media.filename}
                own={own && !message.forward}
                spoiler={media.spoiler}
              />
            </Row>
          )}
        </span>
      </p>
    </Row>
  )
}

function Preview({
  invite,
  big,
  host,
  password,
  remote,
  access,
}: {
  invite: Invite
  big: boolean
  host?: string
  password: string | null
  remote?: InstanceConnection
  access?: InviteAccess
}) {
  const owner = useAccount()
  const { instanceTarget, canView, useViewing, requestViewing } = owner.viewing
  const conn = remote ?? owner.conn
  const account = useStore(s => s.me?.username ?? null)
  const [seen, setSeen] = useState<{
    of: Invite
    id: number | null
    label: boolean
    name: string | null
  } | null>(null)
  const fresh = seen?.of === invite && (!access || access.current()) ? seen : null
  const id = fresh ? fresh.id : invite.preview_channel_id
  const server = invite.server.name
  const label = fresh ? fresh.label : invite.preview_sensitive
  const preview_channel = fresh ? fresh.name : invite.preview_channel
  const local = useStore(s => {
    if (remote || id == null || !s.servers[server]) return undefined
    return instanceTarget(s, server, id)?.sensitive ?? null
  })
  useViewing(s => s.revision)
  const target =
    conn &&
    id != null &&
    typeof label === 'boolean' &&
    local !== null &&
    channelTarget(
      account,
      'instance',
      server,
      { id, name: preview_channel ?? server, sensitive: label || local === true },
      conn
    )
  const allowed = !!target && canView(target)
  useEffect(() => {
    if (!remote && local === null)
      void owner.store
        .getState()
        .discoverChannels(server)
        .catch(background('invite preview channels'))
  }, [owner, remote, local, server])
  if (!target || !conn || !preview_channel) return null
  if (!allowed)
    return (
      <Button
        size="md"
        onClick={() => void requestViewing(target)}
        place={big ? 'self-center' : 'self-start'}
      >
        Open channel preview
      </Button>
    )
  return (
    <PreviewMessages
      ask={{ conn, server, password, id, label: label === true, access }}
      of={target.key}
      channel={preview_channel}
      big={big}
      host={host}
      remote={remote}
      onChanged={changed => setSeen({ of: invite, ...changed })}
    />
  )
}

function PreviewMessages({
  ask,
  of,
  channel,
  big,
  host,
  remote,
  onChanged,
}: {
  ask: PreviewAsk
  of: string
  channel: string
  big: boolean
  host?: string
  remote?: InstanceConnection
  onChanged: (to: PreviewChange) => void
}) {
  const { conn, server, password, id, label, access } = ask
  const load = useRequest(
    () => fetchPreview(ask, onChanged),
    [conn, server, password, id, label, access, of]
  )
  return (
    <Loaded load={load} skeleton={null} what="the channel preview">
      {preview =>
        preview.length === 0 && !big ? null : (
          <Surface tone="high" radius="lg" pad="sm" gap={big ? 'sm' : 'xs'}>
            <p className="min-w-0 text-xs font-medium text-on-surface-variant">
              <Row as="span" gap="2xs">
                <Hash size={12} className="shrink-0" />
                <span className="truncate">{channel}</span>
              </Row>
            </p>
            {preview.length ? (
              <Stack gap={big ? 'sm' : '2xs'}>
                {preview.map(m => (
                  <PreviewLine
                    key={m.id}
                    message={m}
                    big={big}
                    host={host}
                    server={server}
                    remote={remote}
                  />
                ))}
              </Stack>
            ) : (
              <p className="text-left text-xs text-on-surface-variant">No messages yet</p>
            )}
          </Surface>
        )
      }
    </Loaded>
  )
}

interface Body {
  icon: ReactNode
  title: ReactNode
  sub: ReactNode
  actions: ReactNode
  extra?: ReactNode
}

const INVITED = "You've been invited to join a server"

function Heading({ children }: { children: ReactNode }) {
  return (
    <p className="text-2xs font-semibold tracking-wide text-on-surface-variant uppercase">
      {children}
    </p>
  )
}

function Frame({
  big,
  ref,
  children,
}: {
  big: boolean
  ref: Ref<HTMLDivElement>
  children: ReactNode
}) {
  if (big)
    return (
      <div ref={ref} className="w-full max-w-md rounded-hero text-center shadow-elevation-3">
        <Surface tone="low" radius="hero" pad="lg">
          {children}
        </Surface>
      </div>
    )
  return (
    <div ref={ref} className="@container msg-part w-full max-w-md">
      <Surface tone="base" border pad="md" gap="sm">
        {children}
      </Surface>
    </div>
  )
}

function Layout({
  big,
  invalid,
  icon,
  title,
  sub,
  actions,
  extra,
  stack = false,
}: Body & { big: boolean; invalid: boolean; stack?: boolean }) {
  if (big)
    return (
      <Stack gap="lg">
        <Stack gap="md">
          <Stack gap="md">
            <Row gap="none" justify="center">
              {icon}
            </Row>
            <Stack gap="sm">
              <Stack gap="2xs">
                {!invalid && (
                  <p className="text-sm text-on-surface-variant">
                    You&apos;ve been invited to join
                  </p>
                )}
                <h1 className="min-w-0 text-2xl font-semibold">
                  <Row as="span" gap="sm" justify="center">
                    {title}
                  </Row>
                </h1>
              </Stack>
              <div>{sub}</div>
            </Stack>
          </Stack>
          {extra}
        </Stack>
        {actions && <Stack gap="sm">{actions}</Stack>}
      </Stack>
    )
  return (
    <Stack gap="md">
      <Row gap="md" wrap>
        {icon}
        <Stack gap="3xs" place="flex-1">
          <p className="min-w-0 font-semibold">
            <Row as="span" gap="xs">
              {title}
            </Row>
          </p>
          <div>{sub}</div>
        </Stack>
        {actions && (
          <Row
            gap="xs"
            wrap
            align="stretch"
            look={stack ? '' : '@sm:w-auto @sm:shrink-0'}
            place="w-full"
          >
            {actions}
          </Row>
        )}
      </Row>
      {extra}
    </Stack>
  )
}

function Skeleton({ big }: { big: boolean }) {
  const lines = (
    <>
      <span className="h-4 w-36 max-w-full rounded-full bg-surface-container-highest" />
      <span className="h-3 w-24 rounded-full bg-surface-container-highest" />
    </>
  )
  return (
    <div aria-busy aria-label="Loading invite" className={FUNCTIONAL.pulse}>
      {big ? (
        <Stack gap="md" align="center">
          <span className={`${pageTile} shrink-0 bg-surface-container-highest`} />
          <Stack gap="sm" align="center" place="w-full">
            {lines}
          </Stack>
          <span className="h-10 w-full rounded-full bg-surface-container-highest" />
        </Stack>
      ) : (
        <Row gap="md">
          <span className="size-12 shrink-0 rounded-2xl bg-surface-container-highest" />
          <Stack gap="sm" place="flex-1">
            {lines}
          </Stack>
          <span className="h-9 w-16 shrink-0 rounded-full bg-surface-container-highest" />
        </Row>
      )}
    </div>
  )
}

type Outcome = { ok: true } | { ok: false; password: boolean; banned: boolean; message: string }

export function InviteCard({
  server: named,
  password,
  code = null,
  variant,
  autoJoin = false,
}: {
  server: string
  password: string | null
  code?: string | null
  variant: InviteVariant
  autoJoin?: boolean
}) {
  const root = useRef<HTMLDivElement>(null)
  const big = variant === 'page'
  const [unlocked, setUnlocked] = useState<string | null>(null)
  const given = code ?? unlocked ?? password
  const [load, reload] = useInviteLoad(named, given, code, root, big)
  useKeepBottom(root, !big)
  return (
    <Frame ref={root} big={big}>
      <Loaded
        load={load}
        what="this invite"
        hold={false}
        skeleton={
          <>
            {!big && <Heading>{INVITED}</Heading>}
            <Skeleton big={big} />
          </>
        }
      >
        {view => (
          <InviteBody
            view={view}
            named={named}
            password={password}
            given={given}
            code={code}
            big={big}
            autoJoin={autoJoin}
            reload={reload}
            onUnlocked={setUnlocked}
          />
        )}
      </Loaded>
    </Frame>
  )
}

// The card of an invite that answered, in every state the answer can be.
export function InviteBody({
  view: answer,
  named,
  password,
  given,
  code,
  big,
  autoJoin,
  reload,
  onUnlocked,
}: {
  view: InviteView
  named: string
  password: string | null
  given: string | null
  code: string | null
  big: boolean
  autoJoin: boolean
  reload: () => void
  onUnlocked: (password: string) => void
}) {
  const router = useRouter()
  const owner = useAccount()
  const mark = owner.lifetime.sessionMark()
  const data = answer.kind === 'here' ? answer.invite : null
  const server = code ? (data?.server.name ?? '') : named
  const me = useStore(s => s.me)
  const guest = useStore(s => s.guest)
  const hasGrant = useStore(s => server !== '' && s.guestGrants[server] !== undefined)
  const guestsEnabled = useStore(s => s.settings.guests_enabled)
  const joining = useStore(s => s.settings.server_joining)
  const blocked = useStore(joinBlock)
  const consume = useStore(s => s.consumeInviteJoin)
  const joined = useStore(
    s =>
      server !== '' &&
      (s.me
        ? s.me.servers.some(x => x.name === server)
        : s.guest && s.guestServers.includes(server))
  )
  const [busy, setBusy] = useState(false)
  const [note, setNote] = useState<string | null>(null)
  const [asking, setAsking] = useState<{ guest: boolean; error: string | null } | null>(null)
  const [unlocking, setUnlocking] = useState<string | null | false>(false)
  const seen = useRef(joined)
  const nav: Nav = big ? 'replace' : 'push'
  const authed = me !== null || guest
  const status: InviteStatus | null = data ? (joined ? 'member' : data.status) : null

  const guestLink = data?.guests_only === true
  const ticketEnds = data?.password_expires_at ?? null
  const pause = data?.server.joins_paused
  const seconds = Math.floor(time().now() / 1000)
  const soonestEnd = Math.min(
    ticketEnds !== null && ticketEnds > seconds ? ticketEnds : Infinity,
    pause?.until && pause.until > seconds ? pause.until : Infinity
  )
  const now = useNow(Number.isFinite(soonestEnd) ? tickMs(soonestEnd - seconds) : 60_000)
  const paused = !!pause && (pause.until === null || now < pause.until)
  const pauseBlocksJoin =
    paused && status !== 'banned' && (guestLink ? !(guest && joined) : status !== 'member')

  useEffect(() => {
    if (seen.current === joined) return
    seen.current = joined
    reload()
  }, [joined, reload])

  const attempt = async (pw: string | null, asGuest: boolean): Promise<Outcome> => {
    if (!data) return { ok: true }
    if (!asGuest && blocked) return { ok: false, password: false, banned: false, message: blocked }
    const { name, has_password } = data.server
    // A link's code goes along on any server, so the join records the link and lands.
    const sent =
      asGuest && hasGrant ? undefined : has_password ? (pw ?? undefined) : (code ?? undefined)
    setBusy(true)
    setNote(null)
    try {
      const s = owner.store.getState()
      if (asGuest) await s.guestJoinServer(name, sent, nav)
      else await s.joinServer(name, sent, nav, data.channel?.id)
      return { ok: true }
    } catch (e) {
      const retry = needsPassword(e) || deniedAccess(e)
      const refused = refusalOf(e)
      const banned =
        !asGuest &&
        refused.status === 403 &&
        (refused.control === 'ban' || refused.message === 'You are banned from this server')
      const message = needsPassword(e) ? 'Enter the server password' : errorText(e)
      return { ok: false, password: retry, banned, message }
    } finally {
      setBusy(false)
      reload()
    }
  }

  const join = async (asGuest: boolean) => {
    consume()
    const out = await attempt(given, asGuest)
    if (out.ok) return
    if (out.password) setAsking({ guest: asGuest, error: out.message })
    else if (!out.banned) setNote(out.message)
  }

  const submitPassword = async (pw: string) => {
    if (!asking) return null
    const out = await attempt(pw, asking.guest)
    if (out.ok) {
      setAsking(null)
      return null
    }
    if (out.password) return out.message
    setAsking(null)
    if (!out.banned) setNote(out.message)
    return null
  }

  const go = () => {
    consume()
    if (data) void owner.store.getState().openServer(data.server.name, undefined, nav)
  }

  const logIn = (reopen: boolean) => {
    if (client.shown() !== owner || mark !== owner.lifetime.sessionMark()) return
    consume()
    const target = code ? { server: '', password: null, code } : { server, password }
    if (reopen) stashInvite(target, owner.handoff)
    const next = accountPath(reopen ? targetPath(target) : '/', routeOwnerFor(owner))
    router.push(next === '/' ? '/login/' : '/login/?next=' + encodeURIComponent(next))
  }

  const continueAsGuest = async () => {
    consume()
    await owner.store.getState().enterGuest()
    await join(true)
  }

  const visitGuestLink = async () => {
    if (
      !guestsEnabled ||
      !data ||
      !client.canWritePage(owner) ||
      mark !== owner.lifetime.sessionMark()
    )
      return
    consume()
    const origin = owner.conn.origin
    const target = me
      ? (switcherSession({ origin, username: null }) ?? createSavedSession(origin, null))
      : owner
    setBusy(true)
    try {
      await openGuestServer(owner, target, data.server.name, code ?? given ?? undefined, nav)
    } catch (e) {
      if (!client.canWritePage(target)) return
      if (target === owner) setNote(errorText(e))
      else target.store.getState().setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }

  const unlock = async (pw: string) => {
    const refused = await tryInvitePassword(owner, server, pw)
    if (refused !== null) return refused
    setUnlocking(false)
    onUnlocked(pw)
    return null
  }

  useEffect(() => {
    if (!autoJoin || !authed || !status || busy) return
    if (guestLink) {
      consume()
      return
    }
    const step = autoStep(status, guest)
    if (step === 'open') go()
    else if (step === 'stop' || pauseBlocksJoin || blocked) consume()
    else void join(guest)
  })

  const btn = big ? 'w-full' : 'shrink-0'
  const fit = big ? 'break-words' : 'truncate'
  const ticketGone = ticketEnds !== null && ticketEnds <= now
  const hidden = !code && (answer.kind === 'hidden' || ticketGone)
  const invalid = (answer.kind === 'gone' || (code !== null && ticketGone)) && !hidden
  const locked = !authed && answer.kind === 'locked' && !hidden
  const label = code ? 'Server invite' : server

  const body = (): Body | null => {
    if (hidden)
      return {
        icon: (
          <Tile big={big} tone="bg-primary-container text-on-primary-container">
            <Name of={serverCalled(serverInitial(server))} />
          </Tile>
        ),
        title: <Name of={serverCalled(server)} place="min-w-0" look={fit} />,
        sub: (
          <p className="text-xs text-on-surface-variant">Enter the password to view this invite</p>
        ),
        actions: (
          <>
            <Button variant="filled" size="md" onClick={() => setUnlocking(null)} place={btn}>
              Enter password
            </Button>
            {!authed && (
              <Button size="md" onClick={() => logIn(true)} place={btn}>
                Log in
              </Button>
            )}
          </>
        ),
        extra: answer.kind === 'hidden' && answer.denied !== null && given && (
          <p role="alert" className="text-xs text-error">
            {answer.denied}
          </p>
        ),
      }
    if (invalid)
      return {
        icon: (
          <Tile big={big} tone="bg-error-container text-on-error-container">
            <Link2Off size={big ? 36 : 22} />
          </Tile>
        ),
        title: 'Invalid invite',
        sub: (
          <p className="text-xs text-on-surface-variant">
            This invite may have expired, or the server no longer exists.
          </p>
        ),
        actions: big && (
          <Button
            variant="filled"
            size="md"
            onClick={() => (authed ? owner.store.getState().closeInvite() : logIn(false))}
            place={btn}
          >
            {authed ? 'Continue to RChat' : 'Log in'}
          </Button>
        ),
      }
    if (locked)
      return {
        icon: (
          <Tile big={big} tone="bg-primary-container text-on-primary-container">
            {code ? (
              <Lock size={big ? 32 : 20} />
            ) : (
              <Name of={serverCalled(serverInitial(server))} />
            )}
          </Tile>
        ),
        title: code ? label : <Name of={serverCalled(server)} place="min-w-0" look={fit} />,
        sub: <p className="text-xs text-on-surface-variant">Log in to see who&apos;s here.</p>,
        actions: (
          <Button variant="filled" size="md" onClick={() => logIn(true)} place={btn}>
            Log in to join
          </Button>
        ),
      }
    if (!data || !status) return null
    const { name, display_name, has_password } = data.server
    const needs = status === 'readable' ? joinNeeds(has_password, { server_joining: joining }) : ''
    return {
      icon: <ServerTile name={name} displayName={display_name} big={big} look={data.server} />,
      title: (
        <>
          <Name of={serverCalled(display_name)} place="min-w-0" look={fit} />
          {has_password && status !== 'member' && !sharedByCode(data.server.join_mode) && (
            <span title="Password protected" className="shrink-0 text-on-surface-variant">
              <Lock size={big ? 18 : 13} />
            </span>
          )}
        </>
      ),
      sub: (
        <Stack gap={big ? '2xs' : '3xs'}>
          <InviteSummary invite={data} center={big} />
          <Invited invite={data} center={big} />
          <TicketNote invite={data} now={now} center={big} />
        </Stack>
      ),
      actions:
        pauseBlocksJoin &&
        (guestLink || !(status === 'readable' && authed && !guest)) ? null : guestLink &&
          status !== 'banned' ? (
          guestsEnabled && (
            <Button
              variant="filled"
              size="md"
              disabled={busy}
              onClick={() => void visitGuestLink()}
              place={btn}
            >
              {busy ? 'Opening…' : me || guest ? 'Visit as guest' : 'Continue as guest'}
            </Button>
          )
        ) : !authed ? (
          <>
            <Button variant="filled" size="md" onClick={() => logIn(true)} place={btn}>
              Log in to join
            </Button>
            {guestsEnabled && (
              <Button size="md" onClick={() => void continueAsGuest()} place={btn}>
                Continue as guest
              </Button>
            )}
          </>
        ) : status === 'member' ? (
          <Button
            variant="tonal"
            size="md"
            onClick={go}
            title="You're already a member"
            place={btn}
          >
            Go to server
          </Button>
        ) : status === 'banned' ? (
          <Button
            variant="tonal"
            size="md"
            disabled
            title="You are banned from this server"
            place={btn}
          >
            Banned
          </Button>
        ) : status === 'readable' && !guest ? (
          <Button variant="filled" size="md" onClick={go} place={btn}>
            Open
          </Button>
        ) : (
          <Button
            variant="filled"
            size="md"
            disabled={busy || !!blocked}
            onClick={() => void join(guest)}
            place={btn}
          >
            {busy ? 'Joining…' : 'Join'}
          </Button>
        ),
      extra: (
        <>
          {guestLink && !pauseBlocksJoin && status !== 'banned' && (!guestsEnabled || me) && (
            <p className="text-sm text-on-surface-variant">
              {guestsEnabled
                ? 'This invite is for guests.'
                : 'Guest visits are turned off on this site.'}
            </p>
          )}
          {pauseBlocksJoin && (
            <p role="status" className="text-sm text-on-surface-variant">
              {INVITES_PAUSED}
            </p>
          )}
          {status === 'banned' && (
            <p role="status" className="text-sm text-error">
              You are banned from this server
            </p>
          )}
          {blocked &&
            me &&
            !guestLink &&
            !pauseBlocksJoin &&
            status !== 'member' &&
            status !== 'banned' &&
            status !== 'readable' && (
              <p role="status" className="text-sm text-on-surface-variant">
                {blocked}
              </p>
            )}
          {needs && (
            <p className={`text-xs text-on-surface-variant ${big ? 'text-center' : ''}`}>{needs}</p>
          )}
          {note && (
            <p role="alert" className="text-xs text-error">
              {note}
            </p>
          )}
          <Preview invite={data} big={big} password={given} />
        </>
      ),
    }
  }

  if (answer.kind === 'locked' && !locked && !hidden)
    return (
      <>
        {!big && <Heading>{INVITED}</Heading>}
        <ErrorNotice refusal={answer.refusal} lead="Could not load this invite." retry={reload} />
      </>
    )
  const view = body()
  if (!view) return null
  if (!big && !invalid && !guestLink) {
    const { choice } = linkChoice(owner, owner.conn.origin)
    if (choice.kind !== 'open' || choice.owner !== me?.username)
      view.actions = (
        <Button
          variant="filled"
          size="md"
          onClick={() =>
            void routeInstanceLink(owner, {
              origin: owner.conn.origin,
              path: code
                ? targetPath({ server: named, password, code })
                : inviteUrl(named, password, ''),
            })
          }
        >
          Open invite
        </Button>
      )
  }
  return (
    <>
      {!big && <Heading>{invalid ? "You've received an invite, but…" : INVITED}</Heading>}
      <Layout big={big} invalid={invalid} {...view} />
      {asking && data && (
        <PasswordDialog
          name={data.server.display_name}
          initialError={asking.error}
          onSubmit={submitPassword}
          onClose={() => setAsking(null)}
        />
      )}
      {unlocking !== false && (
        <PasswordDialog
          unlock
          name={server}
          initialError={unlocking}
          onSubmit={unlock}
          onClose={() => setUnlocking(false)}
        />
      )}
    </>
  )
}

async function openGuestServer(
  source: AccountSession,
  target: AccountSession,
  server: string,
  password: string | undefined,
  nav: Nav
) {
  if (target !== source) {
    if (!client.show(target, 'none')) return
    if (!target.store.getState().guest) await target.store.getState().bootstrap()
  }
  if (!client.canWritePage(target) || target.store.getState().me) return
  if (!target.store.getState().guest) await target.store.getState().enterGuest()
  if (!client.canWritePage(target) || !target.store.getState().guest) return
  const state = target.store.getState()
  await state.guestJoinServer(server, state.guestGrants[server] ? undefined : password, nav)
}

function RemoteOrigin({ host, name }: { host: string; name?: string }) {
  const say = useNameLabels()
  return (
    <Row as="span" gap="xs" wrap lineGap="3xs" place="max-w-full min-w-0">
      <InstanceChip host={host} />
      {name && name !== host && (
        <Name
          of={instanceName(name)}
          titled={labelWith`${say(instanceAddress(host))} calls itself ${say(instanceName(name))}`}
          place="max-w-full min-w-0"
          look="truncate text-2xs text-on-surface-variant"
        />
      )}
    </Row>
  )
}

const remoteHost = (invite: RemoteInvite) => hostOf(invite.origin) ?? new URL(invite.origin).host

// The way to the invite on its own site: inside the app for one of these sites, else a new tab.
export function OpenRemote({
  invite,
  site,
  account,
}: {
  invite: RemoteInvite
  site: boolean
  account?: AccountSession
}) {
  const owner = useAccount()
  const say = useNameLabels()
  const host = remoteHost(invite)
  const internal = knownLinkOrigin(invite.origin) || site
  const path = invite.url.slice(invite.origin.length)
  const open = () =>
    internal
      ? void routeInstanceLink(owner, { origin: invite.origin, path }, account)
      : openMessageLink(owner, remoteInviteUrl(invite), null, false)
  return (
    <Button
      variant="filled"
      size="md"
      onClick={open}
      title={
        internal
          ? 'Open invite'
          : say.line(
              'Opens the invite in a new tab',
              () => labelWith`Opens ${say(instanceAddress(host))} in a new tab`
            )
      }
      place="max-w-full min-w-0"
    >
      <span className="min-w-0 truncate">
        Open on <Name of={instanceAddress(host)} />
      </span>
      {!internal && <ExternalLink size={14} className="shrink-0" />}
    </Button>
  )
}

function RemoteActions({
  source,
  target,
  invite,
  data,
  access,
}: {
  source: AccountSession
  target: AccountSession
  invite: RemoteInvite
  data: Invite
  access: InviteAccess
}) {
  const [busy, setBusy] = useState(false)
  const [problem, setProblem] = useState<string | null>(null)
  const pause = data.server.joins_paused
  const seconds = Math.floor(time().now() / 1000)
  const now = useNow(pause?.until && pause.until > seconds ? tickMs(pause.until - seconds) : 60_000)
  const openInvite = <OpenRemote invite={invite} site account={target} />
  if (data.status === 'banned')
    return <p className="text-xs text-on-surface-variant">You are banned from this server.</p>
  if (
    pause &&
    (pause.until == null || pause.until > now) &&
    (data.guests_only || data.status !== 'member')
  )
    return (
      <p className="text-xs text-on-surface-variant">
        This server isn&apos;t accepting new members right now.
      </p>
    )
  if (data.status === 'readable' && !data.guests_only) return openInvite
  const act = async () => {
    if (busy || !access.current() || client.shown() !== source || !target.store.getState().me)
      return
    const mark = source.lifetime.sessionMark()
    const nav = source.store.navigationMark()
    const shown = client.shownVersion()
    const current = () =>
      access.current() &&
      client.shown() === source &&
      client.shownVersion() === shown &&
      source.store.navigationMark() === nav &&
      mark === source.lifetime.sessionMark()
    const pass = invite.code ?? invite.password ?? undefined
    setBusy(true)
    setProblem(null)
    try {
      if (data.guests_only) {
        if (!target.store.getState().settings.guests_enabled) return
        const guest =
          switcherSession({ origin: invite.origin, username: null }) ??
          createSavedSession(invite.origin, null)
        await openGuestServer(source, guest, data.server.name, pass, 'push')
        return
      }
      if (data.status !== 'member')
        await target.store.getState().joinServer(data.server.name, pass, 'none', data.channel?.id)
      if (!current()) return
      const path = data.channel
        ? viewPath({ kind: 'channel', server: data.server.name, channelId: data.channel.id })
        : serverPath(data.server.name)
      await routeInstanceLink(source, { origin: invite.origin, path }, target)
    } catch (e) {
      if (current()) setProblem(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  if (data.guests_only && !target.store.getState().settings.guests_enabled)
    return (
      <p className="text-xs text-on-surface-variant">Guest visits are turned off on this site.</p>
    )
  return (
    <Stack gap="xs">
      <Button variant="filled" size="md" disabled={busy} onClick={() => void act()}>
        {busy
          ? 'Opening…'
          : data.guests_only
            ? 'Visit as guest'
            : data.status === 'member'
              ? 'Go to server'
              : 'Join'}
      </Button>
      <FieldError message={problem} />
    </Stack>
  )
}

const brokenTile = (
  <Tile big={false} tone="bg-surface-container-highest text-on-surface-variant">
    <Link2Off size={22} />
  </Tile>
)

// The card of an invite on another site, once that site answered or turned out not to be one.
export function RemoteBody({
  view,
  invite,
  access,
  account,
}: {
  view: RemoteView
  invite: RemoteInvite
  access?: InviteAccess
  account?: AccountSession
}) {
  const source = useAccount()
  const say = useNameLabels()
  const host = remoteHost(invite)
  const openBtn =
    account && access && view.kind === 'here' ? (
      <RemoteActions
        source={source}
        target={account}
        invite={invite}
        data={view.invite}
        access={access}
      />
    ) : (
      <OpenRemote invite={invite} site={view.kind !== 'foreign'} account={account} />
    )
  const where = (
    <RemoteOrigin host={host} name={view.kind === 'foreign' ? undefined : view.info?.name} />
  )
  const body = (): Body => {
    if (view.kind === 'hidden' || view.kind === 'locked')
      return {
        icon: (
          <Tile big={false} tone="bg-primary-container text-on-primary-container">
            {invite.server ? (
              <Name of={serverCalled(serverInitial(invite.server))} />
            ) : (
              <Globe size={22} />
            )}
          </Tile>
        ),
        title: invite.server ? (
          <Name of={serverCalled(invite.server)} look="min-w-0 truncate" />
        ) : (
          'Server invite'
        ),
        sub: (
          <Stack gap="2xs" align="start">
            {where}
            <p className="text-xs text-on-surface-variant">
              {view.kind === 'locked'
                ? 'Sign in to view this invite.'
                : 'Enter the password to view this invite'}
            </p>
          </Stack>
        ),
        actions: (
          <>
            <JoinHere invite={invite} />
            {openBtn}
          </>
        ),
      }
    if (view.kind === 'gone')
      return {
        icon: brokenTile,
        title: 'Invalid invite',
        sub: (
          <Stack gap="2xs" align="start">
            {where}
            <p className="text-xs text-on-surface-variant">
              This invite may have expired, or the server no longer exists.
            </p>
          </Stack>
        ),
        actions: openBtn,
      }
    if (view.kind === 'foreign')
      return {
        icon: brokenTile,
        title: "Couldn't load this invite",
        sub: (
          <Stack gap="2xs" align="start">
            {where}
            <p className="text-xs text-on-surface-variant">
              {view.line === null
                ? 'This link is not an RChat invite, or that site could not be reached.'
                : hostParts(view.line, host).map((p, i) =>
                    p.host ? <Name key={i} of={instanceAddress(p.text)} /> : p.text
                  )}
            </p>
          </Stack>
        ),
        actions: openBtn,
      }
    const { name, display_name, has_password } = view.invite.server
    return {
      icon: (
        <span
          title={say.line(
            'Server icon',
            () => labelWith`${say(serverCalled(display_name))} on ${say(instanceAddress(host))}`
          )}
        >
          <ServerTile
            name={name}
            displayName={display_name}
            big={false}
            look={view.invite.server}
          />
        </span>
      ),
      title: (
        <>
          <Name of={serverCalled(display_name)} look="min-w-0 truncate" />
          {has_password && (
            <span title="Password protected" className="shrink-0 text-on-surface-variant">
              <Lock size={13} />
            </span>
          )}
        </>
      ),
      sub: (
        <Stack gap="2xs" align="start">
          {where}
          <InviteSummary invite={view.invite} />
        </Stack>
      ),
      actions: (
        <>
          {!view.invite.guests_only && <JoinHere invite={{ ...invite, server: name }} />}
          {openBtn}
        </>
      ),
      extra: (
        <Preview
          invite={view.invite}
          big={false}
          host={host}
          password={invite.code ?? invite.password ?? null}
          remote={view.conn}
          access={access}
        />
      ),
    }
  }
  return <Layout big={false} invalid={view.kind === 'gone'} stack {...body()} />
}

function RemoteLoaded({
  invite,
  onResolved,
  account,
}: {
  invite: RemoteInvite
  account?: AccountSession
  onResolved?: (key: string, ok: boolean) => void
}) {
  const source = useAccount()
  const owner = account ?? source
  const { origin, server, password, code } = invite
  const key = remoteKey(invite)
  const observer = useMemo(() => owner.invites.watch(origin), [owner, origin])
  const access = useSyncExternalStore(observer.subscribe, observer.snapshot, observer.snapshot)
  const run = useMemo(() => {
    let again = false
    return (signal: AbortSignal) => {
      const fresh = again
      again = true
      return fetchRemoteInvite(
        owner,
        { origin, server, password: password ?? null, access, code },
        fresh,
        site => {
          if (!signal.aborted) onResolved?.(key, site)
        }
      )
    }
  }, [owner, origin, server, password, code, access, key, onResolved])
  const load = useRequest(run, [run])
  return (
    <Loaded load={load} what="this invite" hold={false} skeleton={<Skeleton big={false} />}>
      {view => <RemoteBody view={view} invite={invite} access={access} account={account} />}
    </Loaded>
  )
}

// A signed preview already includes the guest-safe messages. Loading them
// through the direct preview path would contact the other site a second time.
function HomePreview({
  invite,
  host,
  onResolved,
}: {
  invite: RemoteInvite
  host: string
  onResolved?: (key: string, ok: boolean) => void
}) {
  const owner = useAccount()
  const { server, password } = invite
  const key = remoteKey(invite)
  const [load] = useAccountWork(
    (account, signal) => account.invites.homePreview(host, server, password, signal),
    [host, server, password]
  )
  useEffect(() => {
    if (load.status === 'ready') onResolved?.(key, true)
  }, [load.status, key, onResolved])
  const open = <OpenRemote invite={invite} site />
  if (load.status === 'failed')
    return (
      <Row gap="sm" wrap>
        <span className="text-xs text-on-surface-variant">Preview not available from here.</span>
        {open}
      </Row>
    )
  return (
    <Loaded load={load} what="this invite" hold={false} skeleton={<Skeleton big={false} />}>
      {card => (
        <Layout
          big={false}
          invalid={false}
          stack
          icon={
            <FedPicture picture={card.icon ? { host, server, password } : null} size={44}>
              <ServerTile
                name={server}
                displayName={card.server.display_name}
                big={false}
                look={card.server}
              />
            </FedPicture>
          }
          title={<Name of={serverCalled(card.server.display_name)} look="min-w-0 truncate" />}
          sub={
            <Stack gap="2xs" align="start">
              <RemoteOrigin host={host} />
              <InviteSummary invite={card} />
            </Stack>
          }
          actions={
            <>
              <JoinHere invite={invite} />
              {open}
            </>
          }
          extra={
            card.preview_channel &&
            card.preview.length > 0 && (
              <Surface tone="high" radius="lg" pad="sm" gap="xs">
                <span className="text-xs font-medium text-on-surface-variant">
                  #{card.preview_channel}
                </span>
                {card.preview.map(message => (
                  <PreviewLine
                    key={message.id}
                    message={message}
                    big={false}
                    remote={owner.conn}
                    host={host}
                    server={server}
                  />
                ))}
              </Surface>
            )
          }
        />
      )}
    </Loaded>
  )
}

function HeldRemoteCard({
  owner,
  invite,
  users,
  onResolved,
}: {
  owner: AccountSession
  invite: RemoteInvite
  users: string[]
  onResolved?: (key: string, ok: boolean) => void
}) {
  const [picked, pick] = useState<string | null>(null)
  const [target, setTarget] = useState<AccountSession | null>(null)
  const [problem, setProblem] = useState<string | null>(null)
  const choice = linkChoice(owner, invite.origin).choice
  const username = inviteAccount(users, picked, choice)
  useEffect(() => {
    if (!username) return
    let mounted = true
    const session = heldLinkSession(invite.origin, username)
    if (!session) return
    const ready = async () => {
      if (!session.store.getState().me) await session.store.getState().bootstrap(false)
      if (!mounted) return
      if (session.store.getState().me?.username === username) setTarget(session)
      else setProblem('Sign in again to open this invite.')
    }
    void ready().catch(e => {
      if (mounted) setProblem(errorText(e))
    })
    return () => {
      mounted = false
    }
  }, [owner, invite.origin, username])
  if (username && target?.store.getState().me?.username === username)
    return <RemoteLoaded invite={invite} account={target} onResolved={onResolved} />
  if (problem) return <FieldError message={problem} />
  if (username) return <Skeleton big={false} />
  return (
    <Button
      size="md"
      variant="filled"
      onClick={() => {
        void routeInstanceLink(
          owner,
          { origin: invite.origin, path: invite.url.slice(invite.origin.length) },
          null,
          selected => pick(selected.store.getState().me?.username ?? null)
        )
      }}
    >
      Choose account
    </Button>
  )
}

const noAccounts: string[] = []

export function RemoteInviteCard({
  invite,
  onResolved,
}: {
  invite: RemoteInvite
  onResolved?: (key: string, ok: boolean) => void
}) {
  const previews = useStore(s => s.settings.asset_previews)
  const relayed = useStore(s => supportsLookup(s, 'invites'))
  const say = useNameLabels()
  const key = remoteKey(invite)
  const owner = useAccount()
  const watch = useCallback((changed: () => void) => {
    const off = client.subscribe(changed)
    const book = client.book.subscribe(changed)
    const policy = watchHostedPolicy(changed)
    return () => {
      off()
      book()
      policy()
    }
  }, [])
  const snapshot = useMemo(() => {
    let users = noAccounts
    return () => {
      const next = linkChoice(owner, invite.origin).users
      if (!shallow(users, next)) users = next
      return users
    }
  }, [owner, invite.origin])
  const users = useSyncExternalStore(watch, snapshot, () => noAccounts)
  const cache = owner.invites
  // The shared preview key identifies a server. A password needs a click on
  // this particular link in the current session, even for a known server.
  const [approved, approve] = useState<{
    invite: RemoteInvite
    session: AbortSignal
    throughHome: boolean
  } | null>(null)
  const root = useRef<HTMLDivElement>(null)
  const visible = useVisible(root, false, true)
  const host = remoteHost(invite)
  const status = useHostStatus(previews ? host : null)
  const throughHome = viaHome(invite, status, relayed, owner.conn.origin)
  const wanted =
    previews &&
    (invite.password
      ? approved?.invite.url === invite.url &&
        approved.invite.password === invite.password &&
        approved.throughHome === throughHome &&
        approved.session === owner.lifetime.sessionMark()
      : cache.previewRequested(key))
  const show = visible && throughHome && (!invite.password || wanted)
  useKeepBottom(root, wanted || show)
  if (!previews) return null
  const load = () => {
    if (!invite.password) cache.requestPreview(key)
    approve({ invite, session: owner.lifetime.sessionMark(), throughHome })
  }
  return (
    <Frame ref={root} big={false}>
      <Heading>
        Invite on <Name of={instanceAddress(host)} look="normal-case" />
      </Heading>
      {status?.reachable === false ? (
        <Row gap="sm" wrap>
          <HostNotice status={status} context="invite" />
          <OpenRemote invite={invite} site={false} />
        </Row>
      ) : show ? (
        <HomePreview invite={invite} host={host} onResolved={onResolved} />
      ) : throughHome && (!invite.password || wanted) ? (
        <Skeleton big={false} />
      ) : users.length && (wanted || !invite.password) && (!relayed || status) ? (
        <HeldRemoteCard
          key={JSON.stringify([key, users])}
          invite={invite}
          owner={owner}
          users={users}
          onResolved={onResolved}
        />
      ) : wanted && (!relayed || status) ? (
        <RemoteLoaded invite={invite} onResolved={onResolved} />
      ) : (
        <Layout
          big={false}
          invalid={false}
          icon={
            <Tile big={false} tone="bg-surface-container-highest text-on-surface-variant">
              <Globe size={22} />
            </Tile>
          }
          title={<span className="min-w-0 truncate">Server invite</span>}
          sub={
            <p className="text-xs text-on-surface-variant">
              {invite.password && 'This link has a password. '}
              Loading the preview contacts <Name of={instanceAddress(host)} />.
            </p>
          }
          actions={
            <>
              {knownLinkOrigin(invite.origin) && <OpenRemote invite={invite} site={false} />}
              <JoinHere invite={invite} />
              <Button
                variant="filled"
                size="md"
                onClick={load}
                title={say.line(
                  'Fetch this invite from its site',
                  () => labelWith`Fetch this invite from ${say(instanceAddress(host))}`
                )}
                place="shrink-0"
              >
                Load preview
              </Button>
            </>
          }
        />
      )}
    </Frame>
  )
}

export function InvitePage() {
  const invite = useStore(s => s.invite)
  const closeInvite = useStore(s => s.closeInvite)
  if (!invite) return null
  return (
    <LinkPage closeTitle="Close invite" onClose={closeInvite}>
      <InviteCard
        key={`${invite.server}\n${invite.password ?? ''}\n${invite.code ?? ''}`}
        variant="page"
        server={invite.server}
        password={invite.password}
        code={invite.code ?? null}
        autoJoin={invite.join}
      />
    </LinkPage>
  )
}
