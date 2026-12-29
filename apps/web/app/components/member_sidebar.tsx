'use client'

import { Button, Pressable } from './controls'
import { onboarding, type OnboardingAt } from '../lib/place/onboarding'

import type { Person } from '../lib/people'
import { Name, useNameLabels } from './name'
import { usePersonalNote } from './personal_note'
import { labelWith, personName, p2pName, type NameLabel } from '../lib/names'
import type { Cancel } from '../lib/clock'
import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { ChevronRight, Crown, Ellipsis, Globe, ShieldUser, Timer, UsersRound } from 'lucide-react'
import { BRIDGE_TAG } from '../lib/p2p/bridge_label'
import { openActionMenu } from '../lib/actions/menu'
import { useAccount } from '../lib/client/react'
import { isUnsupported } from '../lib/place/feature'
import { members, type MemberEntry, type MemberItem, type Members } from '../lib/place/members'
import { useFeature, useLive, usePlace } from '../lib/place/react'
import type { Look } from '../lib/role_looks'
import { useMask } from '../lib/store'
import type { Timeout } from '../lib/timeouts'
import { visibleRange } from '../lib/window'
import { longPress } from './context_menu'
import { Inset, Row, Stack, Surface } from './layout'
import { MEMBER_HEIGHT, memberLines, memberOffsets } from './member_window'
import { AccountChip, ContactShield, MemberAvatar, PresenceDot } from './p2p/p2p_badge'
import { MemberCard } from './p2p/p2p_server_roles'
import { Badge, ProfileButton } from './profile_card'
import { RoleIcon } from './role_icon'
import { MemberListSkeleton } from './skeletons'
import { MembersHiddenState } from './members_hidden'
import { TimeoutBadge, timeoutTitle, useMemberTimeout, useNow } from './timeout_dialog'
import { Masked, Sentinel } from './ui'
import { UserAvatar } from './user_avatar'
import { PeerActorTag, ViewActorTag } from './view_actor'
import { time } from '../lib/platform/time'

const OVERSCAN = 400

function useWindowed(items: MemberItem[]) {
  const [el, ref] = useState<HTMLElement | null>(null)
  const unit = useRef<HTMLSpanElement>(null)
  const [line, setLine] = useState(16)
  const [port, setPort] = useState({ top: 0, height: 800 })
  useEffect(() => {
    if (!el) return
    let frame: Cancel | null = null
    const read = () => {
      frame = null
      setPort(p =>
        p.top === el.scrollTop && p.height === el.clientHeight
          ? p
          : { top: el.scrollTop, height: el.clientHeight }
      )
    }
    const onScroll = () => {
      if (!frame) frame = time().frame(read)
    }
    read()
    el.addEventListener('scroll', onScroll, { passive: true })
    // Measure just one h-4 block, independent of the number of mounted rows.
    const ro = new ResizeObserver(entries => {
      for (const entry of entries) {
        if (entry.target === unit.current && entry.contentRect.height > 0)
          setLine(entry.contentRect.height)
      }
      onScroll()
    })
    ro.observe(el)
    if (unit.current) ro.observe(unit.current)
    return () => {
      el.removeEventListener('scroll', onScroll)
      ro.disconnect()
      frame?.()
    }
  }, [el])
  const prefix = useMemo(() => memberOffsets(items, line), [items, line])
  const range = visibleRange(prefix, port.top, port.height, OVERSCAN)
  return { ref, unit, range }
}

// A row's name, sized to the room the badges leave, and its role icon; its title has the whole
// name.
export const MemberName = ({
  user,
  color,
  icon,
  titled,
}: {
  user: Person
  color?: string
  icon?: Look['icon']
  titled?: NameLabel
}) => (
  <Row as="span" gap="2xs" place="flex-1">
    <Name
      of={personName(user)}
      withUsername
      titled={titled}
      fit
      color={color}
      place="min-w-0"
      look="truncate text-sm font-medium"
    />
    <RoleIcon emoji={icon?.emoji} role={icon?.role} />
  </Row>
)

export function MemberTimeout({ server, username }: { server: string; username: string }) {
  const t = useMemberTimeout(server, username)
  return t ? <TimeoutBadge t={t} compact /> : null
}

const asideCls =
  'member-list flex h-full max-h-full min-h-0 w-60 max-w-full min-w-0 flex-col bg-surface-container-low lg:w-pane-members'

// The timer of a row's timeout, until it ends.
function RowTimeout({ t, crowded }: { t: Timeout; crowded: boolean }) {
  const now = useNow(t.ends > time().now())
  if (t.ends <= now) return null
  if (!crowded) return <TimeoutBadge t={t} compact />
  const title = timeoutTitle(t, now)
  return (
    <>
      <span className="hidden @3xs/member:flex">
        <TimeoutBadge t={t} compact />
      </span>
      <span
        role="img"
        title={title}
        aria-label={title}
        className="flex shrink-0 text-error @3xs/member:hidden"
      >
        <Timer size={14} aria-hidden />
      </span>
    </>
  )
}

function Face({ entry }: { entry: MemberEntry }) {
  const { face } = entry
  return (
    <span className="relative shrink-0">
      <span className={entry.faded || !entry.online ? 'flex opacity-70' : 'flex'}>
        {face.kind === 'account' ? (
          <UserAvatar person={face.user} size={28} />
        ) : (
          <MemberAvatar members={face.of} ik={face.ik} size={28} />
        )}
      </span>
      {entry.dot && <PresenceDot presence={entry.online ? 'online' : 'offline'} />}
    </span>
  )
}

// The pane can be narrower than the device. Keep the role recognizable
// without squeezing the name out of a narrow or zoomed row.
function MemberRole({ role }: { role: 'Creator' | 'Admin' }) {
  const creator = role === 'Creator'
  const Icon = creator ? Crown : ShieldUser
  return (
    <>
      <span className="hidden shrink-0 @3xs/member:flex">
        <Badge tone={creator ? 'tertiary' : 'primary'}>{role}</Badge>
      </span>
      <span
        title={role}
        aria-label={role}
        role="img"
        className={`flex shrink-0 @3xs/member:hidden ${creator ? 'text-tertiary' : 'text-primary'}`}
      >
        <Icon size={14} aria-hidden />
      </span>
    </>
  )
}

function MemberRow({
  entry,
  mask,
}: {
  entry: MemberEntry
  mask: ((text: string) => string) | null
}) {
  const acct = useAccount()
  const place = usePlace()
  const { face, look, opens } = entry
  const details = useId()
  const note = usePersonalNote(entry.who, face.kind === 'key')
  const say = useNameLabels()
  const name = face.kind === 'account' ? personName(face.user) : p2pName(entry.name, entry.own)
  const label = say(name, 'member', true)
  const title = note.text
    ? labelWith`${label}
${say.covered(note.text, 'Personal note', true)}`
    : undefined
  const identity = place?.kind === 'p2pRoom' ? place.app : undefined
  const menu = (x: number, y: number) => {
    if (entry.menu)
      openActionMenu(
        x,
        y,
        entry.menu,
        opens.kind === 'card'
          ? { header: <MemberCard room={opens.room} ik={entry.who} /> }
          : undefined,
        acct,
        identity
      )
  }
  const under = (el: HTMLElement) => {
    const r = el.getBoundingClientRect()
    menu(r.left + 24, r.bottom)
  }
  const icon = look.icon && { ...look.icon, role: mask ? mask(look.icon.role) : look.icon.role }
  const Action = opens.kind === 'profile' ? ChevronRight : Ellipsis
  const marks = entry.tags.length + Number(!!entry.shield)
  const stacked = marks > 1 || !!entry.timeout
  const hasDetails = marks > 0 || !!entry.timeout || entry.dot || !!icon?.emoji
  const describedBy =
    [hasDetails && details, entry.chip && `${details}-link`, entry.note && `${details}-note`]
      .filter(Boolean)
      .join(' ') || undefined
  const row = (
    <Surface
      as="span"
      row
      pad="xs"
      inset="sides"
      gap="2xs"
      tone="plain"
      radius="lg"
      look={`${MEMBER_HEIGHT[memberLines(entry)]} @container/member hover:bg-surface-container-high group-focus-visible/member:bg-surface-container-high ${entry.faded || !entry.online ? 'text-on-surface-variant' : ''}`}
      place="w-full"
    >
      <Face entry={entry} />
      <span className={`flex min-w-0 flex-1 ${stacked ? 'flex-col' : 'items-center'}`}>
        <span className={`flex min-w-0 flex-col ${stacked ? '' : 'flex-1'}`}>
          {face.kind === 'account' ? (
            <MemberName user={face.user} color={look.color} icon={icon} titled={title} />
          ) : (
            <Row as="span" gap="2xs" place="min-w-0">
              <Name
                of={p2pName(entry.name, entry.own)}
                titled={title}
                color={look.color}
                fit
                look="min-w-0 truncate text-sm font-medium"
              />
              <RoleIcon emoji={icon?.emoji} role={icon?.role} />
            </Row>
          )}
          {entry.chip && (
            <span id={`${details}-link`} className="flex h-4 min-w-0">
              <AccountChip ik={entry.chip} size="short" />
            </span>
          )}
          {entry.note && (
            <span
              id={`${details}-note`}
              data-member-note
              className="h-4 truncate text-xs text-on-surface-variant"
            >
              {entry.note}
            </span>
          )}
        </span>
        {hasDetails && (
          <Row as="span" id={details} gap="3xs" place="shrink-0">
            {entry.dot && <span className="sr-only">{entry.online ? 'Online' : 'Offline'}</span>}
            {icon?.emoji && <span className="sr-only">{icon.role}</span>}
            {entry.timeout && <RowTimeout t={entry.timeout} crowded={marks > 0} />}
            {entry.tags.includes('creator') && <MemberRole role="Creator" />}
            {entry.tags.includes('admin') && <MemberRole role="Admin" />}
            {entry.tags.includes('owner') && (
              <span
                title="Owner"
                aria-label="Owner"
                role="img"
                className="flex shrink-0 text-tertiary"
              >
                <Crown size={14} />
              </span>
            )}
            {entry.tags.includes('bridge') && (
              <span
                title={BRIDGE_TAG}
                aria-label={BRIDGE_TAG}
                role="img"
                className="flex shrink-0 text-on-surface-variant"
              >
                <Globe size={14} />
              </span>
            )}
            {entry.shield && <ContactShield kind={entry.shield} size={14} />}
          </Row>
        )}
      </span>
      <Action
        size={14}
        aria-hidden
        className="shrink-0 text-on-surface-variant group-hover/member:text-primary group-focus-visible/member:text-primary"
      />
    </Surface>
  )
  const press = entry.menu ? longPress(menu) : {}
  return opens.kind === 'profile' ? (
    <ProfileButton
      user={opens.user}
      server={opens.server}
      data-member={entry.who}
      title={title}
      label={labelWith`View profile for ${label}`}
      aria-haspopup="dialog"
      aria-describedby={describedBy}
      place="group/member"
      {...press}
      shape="row"
    >
      {row}
    </ProfileButton>
  ) : (
    <Pressable
      data-member={entry.who}
      title={title}
      label={labelWith`Member actions for ${label}`}
      aria-describedby={describedBy}
      place="group/member"
      {...press}
      shape="row"
      aria-haspopup="menu"
      onClick={e => under(e.currentTarget)}
    >
      {row}
    </Pressable>
  )
}

function Head({ item, masked }: { item: Extract<MemberItem, { kind: 'head' }>; masked: boolean }) {
  return (
    <Inset
      data-member-group={item.key}
      as="h3"
      row
      pad="sm"
      inset="bar"
      align="end"
      gap="xs"
      text="xs"
      ink="muted"
      look="h-10 font-semibold tracking-wide"
    >
      {item.dot && (
        <span
          aria-hidden
          className="h-2 w-2 shrink-0 rounded-full"
          style={{ backgroundColor: item.dot }}
        />
      )}
      <span className="min-w-0 truncate">{masked ? <Masked text={item.label} /> : item.label}</span>
      {item.count !== null && (
        <span className="shrink-0 font-normal tabular-nums">({item.count})</span>
      )}
    </Inset>
  )
}

function WaitingCount({ at }: { at: OnboardingAt }) {
  const count = useLive(at.waitingCount)
  const moderates = useLive(at.moderates)
  if (!moderates || !count) return null
  return (
    <Button variant="tonal" place="w-full" onClick={at.openWaiting}>
      Waiting ({count})
    </Button>
  )
}

function WaitingHeader() {
  const at = useFeature(onboarding)
  return isUnsupported(at) ? null : <WaitingCount at={at} />
}

// The member list of a hosted server or a P2P room: its groups, 50 members at a time, each row
// with the member's menu.
function MemberListView({ of }: { of: Members }) {
  const list = useLive(of.list)
  useEffect(() => of.watch(), [of])
  const mask = useMask(list.ownText)
  const { ref, unit, range } = useWindowed(list.items)
  if (list.state === 'none') return null
  return (
    <aside aria-label="Members" aria-busy={list.state === 'loading'} className={asideCls}>
      <Inset
        as="header"
        pad="lg"
        inset="bar"
        gap="xs"
        justify="center"
        border="bottom"
        look="min-h-12"
        place="shrink-0"
      >
        <Row gap="xs" wrap justify="between">
          <Row as="h2" gap="sm" text="sm" look="font-semibold">
            <UsersRound size={16} className="shrink-0 text-on-surface-variant" aria-hidden />
            <span className="truncate">Members</span>
          </Row>
          {list.byIdentity ? <PeerActorTag header /> : <ViewActorTag header />}
        </Row>
        {list.state === 'ready' && <WaitingHeader />}
      </Inset>
      {list.state === 'loading' ? (
        <div className="min-h-0 overflow-hidden">
          <MemberListSkeleton seed={list.seed} />
        </div>
      ) : list.state === 'hidden' ? (
        <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain">
          <MembersHiddenState why={list.why ?? 'outside'} />
        </div>
      ) : (
        <div
          ref={ref}
          data-members
          className="relative min-h-0 flex-1 overflow-y-auto overscroll-contain"
        >
          <span ref={unit} aria-hidden className="invisible pointer-events-none absolute h-4" />
          {!list.items.length && (
            <Inset
              as="p"
              role="status"
              pad="md"
              text="sm"
              ink="muted"
              look="text-center wrap-anywhere"
            >
              No members to show.
            </Inset>
          )}
          <Stack gap="none">
            <div style={{ height: range.before }} />
            {list.items
              .slice(range.start, range.end)
              .map(item =>
                item.kind === 'head' ? (
                  <Head key={item.key} item={item} masked={list.masked} />
                ) : item.kind === 'more' ? (
                  <Sentinel key={item.key} onVisible={item.load} />
                ) : (
                  <MemberRow key={item.key} entry={item.entry} mask={list.masked ? mask : null} />
                )
              )}
            <div style={{ height: range.after }} />
          </Stack>
        </div>
      )}
    </aside>
  )
}

export default function MemberSidebar() {
  const here = useFeature(members)
  return isUnsupported(here) ? null : <MemberListView of={here} />
}
