'use client'
import { PersonalNote } from '../personal_note'
import { Covered } from '../covered'
import { Button, IconButton, CardButton } from '../controls'
import { Name, useNameLabels } from '../name'
import { p2pName, type NameLabeller, labelWith, unnamed } from '../../lib/names'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'
import type { P2pApp } from '../../lib/p2p/app/runtime'

import { useAccount } from '../../lib/client/react'
import { client } from '../../lib/client/client'

import { useState, type ReactNode } from 'react'
import { Crown, X } from 'lucide-react'
import { useMask } from '../../lib/store'

import { ownsP2pServer } from '../../lib/p2p/server/types'
import { registerAppActions } from '../../lib/actions'
import { ctxFor } from '../../lib/actions/ctx'
import { itemFor, menuItems } from '../../lib/actions/menu'
import { peerServer } from '../../lib/actions/p2p_server'
import type { Target } from '../../lib/actions/types'
import {
  ROLE_LOCKED,
  hex,
  mayTakeRole,
  mayWriteRow,
  nameColor,
  subjectName,
} from '../../lib/p2p/roles'
import { RULES_NEXT } from '../../lib/p2p/acl/rules'
import { fromWire } from '../../lib/perms'
import { p2pMaskIn, type RuleSource } from '../../lib/perm_source'
import { subjectNames, syncConfirmText } from '../../lib/categories'
import { usePermissionRules } from '../use_permission_rules'
import { RuleEditor } from '../rule_editor'
import { PeerActorTag } from '../view_actor'
import { EVERYONE, P } from '../../lib/p2p/state'
import { shownBanner, shownBio } from '../../lib/server_profile'
import type {
  CategoryView,
  ChannelView,
  MemberView,
  RoleView,
  ServerView,
} from '../../lib/p2p/server'
import { allowListTitle, emptyAllowText, type RestrictKey } from '../../lib/channel_access'
import { matching, nextPage, page, PAGE } from '../../lib/paging'
import { Row, Stack, Surface } from '../layout'
import { RestrictionToggles, SlowmodeField } from '../settings_fields'
import { Dialog, fieldCls, Masked } from '../ui'
import { PeerTimeoutBadge } from '../timeout_dialog'
import { MemberAvatar } from './p2p_badge'
import { P2pRoom } from '../../lib/place/place'
import { ProfileVoice } from '../profile_voice'
import { PictureMenu } from '../picture_menu'

// Roles and channel permissions of a P2P server: the role editor (drag order,
// names, colors, permission toggles), a member's roles (menu and card), and a channel's
// restrictions, allow list and slow mode, on the controls instance servers use. Every change is a
// signed event members check against the rules.

const can = (v: ServerView, bit: number) => v.me === 'join' && (v.perms & bit) !== 0

// Who can still see or send in a restricted channel nobody is let into.
const NOBODY = 'owners and members with Manage channels'

const Note = ({ children }: { children: ReactNode }) => (
  <p className="text-xs text-on-surface-variant">{children}</p>
)

const swatch = (c: number | null) => ({ backgroundColor: hex(c) ?? 'var(--color-outline)' })

const rows = (
  target: Target,
  acct = client.shown(),
  identity = acct.identities.viewed() ?? null
) => {
  registerAppActions()
  return menuItems(ctxFor(acct.store.getState(), target, 'menu', acct, identity))
}

// A role's menu (right-click, long-press): move it a step, or delete it.
export const roleItems = (
  v: ServerView,
  r: RoleView,
  acct = client.shown(),
  identity = acct.identities.viewed() ?? null
) => rows({ kind: 'p2p_role', v, r }, acct, identity)

// ----- A member's roles -----

// The roles we may give or take, as the member menu's Roles submenu lists them.
export const roleMenuItems = (
  v: ServerView,
  m: MemberView,
  acct = client.shown(),
  identity = acct.identities.viewed() ?? null
) => {
  registerAppActions()
  const ctx = ctxFor(acct.store.getState(), { kind: 'p2p_member', v, m }, 'menu', acct, identity)
  return itemFor('p2p_member_roles', ctx)?.submenu ?? []
}

// The card on top of a member's menu: who they are and their roles, each removable where we may.
function MemberCardBody({ room, ik }: { room: string; ik: string }) {
  const identity = useP2pApp()!

  const acct = useAccount()

  const v = useP2p(s => s.servers[room])
  const me = useP2p(s => s.me)
  const own = useP2p(s => ownsP2pServer(v, s.me))
  const say = useNameLabels()
  const m = v?.members.find(x => x.ik === ik)
  if (!v || !m) return null
  const roles = m.roles.flatMap(id => v.roles.find(r => r.id === id) ?? [])
  const self = m.ik === me
  const bio = shownBio({ username: m.ik }, { server_bio: m.bio })
  // Under a server name, the name they give themselves everywhere.
  const global = m.nick !== undefined && m.nick === m.name ? identity.profileName(m.ik, room) : null
  return (
    <Surface data-p2p-member-card pad="2xs" gap="sm" tone="plain" radius="none">
      {m.bn && (
        <div
          aria-hidden
          data-p2p-member-banner
          className="h-8 rounded-lg"
          style={{
            background: shownBanner(
              {
                username: m.ik,
                avatar_kind: m.av?.kind ?? 'identicon',
                avatar_color: m.av?.bg ?? null,
              },
              { server_banner: m.bn }
            ),
          }}
        />
      )}
      <Row gap="sm">
        <PictureMenu subject={{ kind: 'peer', room, ik }}>
          <MemberAvatar members={v.members} ik={m.ik} size={40} animate />
        </PictureMenu>
        <span className="flex min-w-0 flex-1 flex-col">
          <Name
            of={p2pName(m.name, self)}
            color={nameColor(m, v.roles)}
            look="truncate text-sm font-semibold"
          />
          {global && global !== m.name && (
            <Name data-p2p-member-global of={p2pName(global, self)} look="truncate text-xs" />
          )}
          <span className="text-xs text-on-surface-variant">
            {m.owner ? 'Owner' : m.admin ? 'Admin' : m.m === 'join' ? 'Member' : 'Invited'}
          </span>
        </span>
        {(m.ik === me || can(v, P.TimeoutMembers)) && <PeerTimeoutBadge m={m} />}
        {m.owner && (
          <span title="Owner" aria-label="Owner" role="img" className="flex text-tertiary">
            <Crown size={14} />
          </span>
        )}
      </Row>
      {bio && (
        <Covered
          what="about"
          as="p"
          data-p2p-member-bio
          look="text-xs break-words whitespace-pre-wrap text-on-surface"
        >
          <Masked text={bio} own={self} />
        </Covered>
      )}
      <ProfileVoice
        place={P2pRoom.open(identity, room)}
        who={ik}
        close={acct.store.getState().closeContextMenu}
      />
      <PersonalNote person={ik} peer />
      {m.profileLocked && m.resetProfile && (
        <p data-p2p-member-locked className="text-xs text-on-surface-variant">
          Server profile locked
        </p>
      )}
      {roles.length > 0 && (
        <Row as="ul" aria-label="Roles" gap="2xs" align="stretch" wrap>
          {roles.map(r => (
            <Surface
              key={r.id}
              data-p2p-role-chip={r.name}
              pad="sm"
              inset="chip"
              gap="2xs"
              row
              tone="highest"
              radius="full"
              text="xs"
            >
              <span aria-hidden className="h-2.5 w-2.5 rounded-full" style={swatch(r.color)} />
              <Masked text={r.name} own={own} />
              {mayTakeRole(v, m, r, me) ? (
                <IconButton
                  icon={X}
                  label={labelWith`Remove ${say.covered(r.name, 'this role', own)}`}
                  tone="danger"
                  size="xs"
                  onClick={e => {
                    e.stopPropagation()
                    peerServer.forIdentity(identity).takeRole(v, m, r, acct)
                  }}
                />
              ) : (
                <span className="w-1" />
              )}
            </Surface>
          ))}
        </Row>
      )}
    </Surface>
  )
}

// ----- A channel's permissions -----

// A subject's name as a label: @everyone, the role's or the member's.
const subjectText =
  (identity: P2pApp) =>
  (say: NameLabeller, v: ServerView, subj: string, me: string | null, ownServer: boolean) => {
    const { memberName } = identity
    return subj === `r:${EVERYONE}`
      ? unnamed('@everyone')
      : subj.startsWith('r:')
        ? say.covered(
            v.roles.find(x => `r:${x.id}` === subj)?.name ?? 'Deleted role',
            'this role',
            ownServer
          )
        : say(p2pName(memberName(v.id, subj.slice(2)), subj === `u:${me}`), 'this member')
  }

function SubjectName({ v, subj }: { v: ServerView; subj: string }) {
  const identity = useP2pApp()!
  const { memberName } = identity

  const own = useP2p(s => ownsP2pServer(v, s.me))
  const me = useP2p(s => s.me)
  if (subj === `r:${EVERYONE}`)
    return <span className="min-w-0 flex-1 truncate text-sm">@everyone</span>
  if (subj.startsWith('r:')) {
    const r = v.roles.find(x => `r:${x.id}` === subj)
    return (
      <Row as="span" gap="xs" place="flex-1">
        <span
          aria-hidden
          className="h-2.5 w-2.5 shrink-0 rounded-full"
          style={swatch(r?.color ?? null)}
        />
        <span className="truncate text-sm">
          <Masked text={r?.name ?? 'Deleted role'} own={own} />
        </span>
      </Row>
    )
  }
  const ik = subj.slice(2)
  return (
    <Row as="span" gap="xs" place="flex-1">
      <MemberAvatar members={v.members} ik={ik} size={20} />
      <Name of={p2pName(memberName(v.id, ik), ik === me)} look="truncate text-sm" />
    </Row>
  )
}

// Members to add to an allow list: searched by name, 50 at a time.
function MemberPickerBody({
  people,
  onPick,
}: {
  people: MemberView[]
  onPick: (m: MemberView) => void
}) {
  const me = useP2p(s => s.me)
  const [q, setQ] = useState('')
  const [shown, setShown] = useState(PAGE)
  const found = matching(people, q, m => m.name)
  const { items, more } = page(found, shown)
  return (
    <Stack data-p2p-member-picker gap="2xs">
      <input
        value={q}
        onChange={e => {
          setQ(e.target.value)
          setShown(PAGE)
        }}
        placeholder="Search members"
        aria-label="Search members"
        className={fieldCls}
      />
      <ul aria-label="Members" className="max-h-48 overflow-y-auto rounded-lg bg-surface-container">
        {items.map(m => (
          <li key={m.ik}>
            <CardButton onClick={() => onPick(m)} pad="sm" place="w-full">
              <MemberAvatar members={items} ik={m.ik} size={24} />
              <Name of={p2pName(m.name, m.ik === me)} look="min-w-0 truncate" />
            </CardButton>
          </li>
        ))}
        {found.length === 0 && (
          <Surface as="li" pad="sm" tone="plain" radius="none">
            <span className="text-sm text-on-surface-variant">No matching members.</span>
          </Surface>
        )}
      </ul>
      {more && (
        <Button place="self-start" onClick={() => setShown(n => nextPage(n, found.length))}>
          Show more
        </Button>
      )}
    </Stack>
  )
}

// A channel's overwrites, switches and slow mode, or a category's overwrites (which reach the
// channels synced with it), in the shared rule editor.
function ChannelAccessBody({
  v,
  c: channel,
  cat,
}: {
  v: ServerView
  c?: ChannelView
  cat?: CategoryView
}) {
  const identity = useP2pApp()!
  const { p2pServer } = identity
  const acct = useAccount()
  const ready = usePermissionRules()
  const [picking, setPicking] = useState(false)
  const me = useP2p(s => s.me)
  const own = useP2p(s => ownsP2pServer(v, s.me))
  const maskRole = useMask(own)
  const say = useNameLabels()
  if (!ready) return null
  const over = (channel ?? cat)?.over ?? ({} as ChannelView['over'])
  const id = channel?.id ?? cat?.id ?? ''
  const rules = v.rules
  const voice = channel?.kind === 'voice'
  const write = (subj: string, o: { allow: number; deny: number }) =>
    channel
      ? p2pServer.setOverwrite(v.id, id, subj, o)
      : p2pServer.setCategoryOverwrite(v.id, id, subj, o)
  const everyone = `r:${EVERYONE}`
  const held = v.members.find(m => m.ik === me)?.roles ?? []
  const maskIn = (o: ChannelView['over'], c: ChannelView | undefined) =>
    p2pMaskIn(
      v.perms,
      own,
      held,
      me ?? '',
      o,
      { restrictView: c?.restrict_view === true, restrictSend: c?.restrict_send === true },
      rules
    )
  const src: RuleSource = {
    ruleset: rules,
    place: channel ? (voice ? 'voice' : 'text') : 'category',
    everyone,
    rows: Object.entries(over)
      .filter(([subj]) => subj.startsWith('r:') || subj.startsWith('u:'))
      .map(([subject, o]) => ({
        subject,
        allow: BigInt(o.allow),
        deny: BigInt(o.deny),
        merge: false,
      })),
    canonical: bits => fromWire(Number(bits), rules),
    mine: maskIn(over, channel),
    also: cat ? v.channels.filter(c => c.cat === cat.id && c.sync).map(c => maskIn(c.over, c)) : [],
    exempt: rules < RULES_NEXT || own,
    subjectOk: subj => mayWriteRow(v, subj),
    lock: subj => (mayWriteRow(v, subj) ? null : ROLE_LOCKED),
    merges: false,
    write: (subj, o) => write(subj, { allow: Number(o.allow), deny: Number(o.deny) }),
    clear: subj => write(subj, { allow: 0, deny: 0 }),
    everyoneBits: BigInt(v.everyone ?? 0),
    roleBits: Object.fromEntries((v.roles ?? []).map(r => [`r:${r.id}`, BigInt(r.bits)])),
    memberRoles: subj =>
      (v.members.find(m => `u:${m.ik}` === subj)?.roles ?? []).map(r => `r:${r}`),
    memberWho: subj =>
      v.members.find(m => `u:${m.ik}` === subj)?.owner ? { kind: 'owner' } : undefined,
    restrictView: channel?.restrict_view === true,
    restrictSend: channel?.restrict_send === true,
  }
  const listed = (subj: string) => src.rows.some(r => r.subject === subj)
  const label = (subj: string) => subjectText(identity)(say, v, subj, me, own)
  const people = v.members
    .filter(m => m.m === 'join' && m.below && !m.owner && !listed(`u:${m.ik}`))
    .sort((a, b) => a.name.localeCompare(b.name))
  const restricted = !!channel?.restrict_view || (!voice && !!channel?.restrict_send)
  const toggle = (key: RestrictKey) =>
    channel &&
    void p2pServer.editChannel(
      v.id,
      id,
      key === 'restrict_view'
        ? { restrict_view: !channel.restrict_view }
        : { restrict_send: !channel.restrict_send }
    )
  const category = channel && v.categories.find(x => x.id === channel.cat)
  const syncNow = async () => {
    if (!channel || !category) return
    const widens = await p2pServer.syncWidens(v.id, id)
    if (widens === null) return
    const go = () => void p2pServer.syncChannel(v.id, id)
    if (!widens.length) return go()
    acct.store.getState().askConfirm({
      title: 'Sync Permissions',
      body: syncConfirmText(
        category.name,
        `#${channel.name}`,
        subjectNames(widens, subj => subjectName(v, subj, say, own))
      ),
      confirm: 'Sync',
      action: go,
    })
  }
  const synced = cat ? v.channels.filter(c => c.cat === cat.id && c.sync).length : 0
  return (
    <Stack data-p2p-channel-access gap="sm">
      <RuleEditor
        src={src}
        label={label}
        render={subj => <SubjectName v={v} subj={subj} />}
        roleOrder={v.roles.map(r => `r:${r.id}`)}
        addable={[
          ...(mayWriteRow(v, everyone) ? [{ subject: everyone, label: '@everyone' }] : []),
          ...v.roles
            .filter(r => r.below)
            .map(r => ({ subject: `r:${r.id}`, label: maskRole(r.name) })),
        ]}
        memberPicker={pick =>
          people.length > 0 && (
            <Stack gap="sm" place="w-full">
              <Button
                place="self-start"
                type="button"
                onClick={() => setPicking(p => !p)}
                aria-expanded={picking}
              >
                Add member
              </Button>
              {picking && (
                <MemberPicker
                  people={people}
                  onPick={m => {
                    pick(`u:${m.ik}`)
                    setPicking(false)
                  }}
                />
              )}
            </Stack>
          )
        }
        empty={
          channel
            ? emptyAllowText(!!channel.restrict_view, !voice && !!channel.restrict_send, NOBODY)
            : undefined
        }
      >
        {channel ? (
          <>
            {category && (
              <Row data-p2p-sync gap="sm" wrap text="xs" ink="muted">
                <span className="min-w-0 flex-1">
                  {channel.sync
                    ? `Synced with ${category.name}. Changing a rule here stops it.`
                    : `Not synced with ${category.name}.`}
                </span>
                {!channel.sync && (
                  <Button type="button" onClick={() => void syncNow()}>
                    Sync now
                  </Button>
                )}
              </Row>
            )}
            <RestrictionToggles nobody={NOBODY} value={channel} onToggle={toggle} send={!voice} />
            <p className="text-xs font-medium text-on-surface-variant">
              {allowListTitle(restricted)}
            </p>
          </>
        ) : (
          <Note>
            {synced === 1
              ? 'Applies to 1 synced channel.'
              : `Applies to ${synced} synced channels.`}
          </Note>
        )}
      </RuleEditor>
      {channel && !voice && (
        <SlowmodeField
          current={channel.slow ?? 0}
          onApply={n => void p2pServer.editChannel(v.id, id, { slow: n })}
        />
      )}
    </Stack>
  )
}

// A channel's or category's permissions as a dialog, from its menu.
function PermsDialogBody({ room, ch, cat }: { room: string; ch?: string; cat?: string }) {
  const identity = useP2pApp()!
  const v = useP2p(s => s.servers[room])
  const c = ch ? v?.channels.find(x => x.id === ch) : undefined
  const g = cat ? v?.categories.find(x => x.id === cat) : undefined
  if (!v || (!c && !g)) return null
  const title = c
    ? `${c.kind === 'voice' ? c.name : `#${c.name}`} permissions`
    : `${g!.name} permissions`
  return (
    <Dialog actor={<PeerActorTag header />} full title={title} onClose={identity.p2p.closeDialog}>
      <ChannelAccess v={v} {...(c ? { c } : { cat: g })} />
    </Dialog>
  )
}

export const MemberCard = withP2pIdentity(MemberCardBody)
export const MemberPicker = withP2pIdentity(MemberPickerBody)
export const ChannelAccess = withP2pIdentity(ChannelAccessBody)
export const PermsDialog = withP2pIdentity(PermsDialogBody)
