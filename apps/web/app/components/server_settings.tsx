'use client'
import { ask, sendTo } from '../lib/asks'

import { sharedSection } from './settings_sections'
import { OverviewSection } from './overview_section'
import { MemberSearchSection } from './member_search_section'
import { personName } from '../lib/names'
import { Name } from './name'
import { ViewActorTag } from './view_actor'
import { ServerStorage } from './server_storage'
import { useAccount } from '../lib/client/react'

import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from 'react'
import { Hash, Lock, Volume2 } from 'lucide-react'
import { openChoiceMenu } from '../lib/actions/menu'
import { REASON_MAX } from '../lib/reasons'
import {
  changeableRoles,
  errorText,
  serverAdminPerms,
  useStore,
  type ConfirmRequest,
} from '../lib/store'
import {
  NAME_MAX,
  PERM_ITEMS,
  adminMask,
  canGrant,
  canPromote,
  canSetAdminPerms,
  REVOKE_RAISES,
  canRevoke,
  passwordDone,
  passwordPrompt,
  rolePerms,
} from '../lib/rules'
import { goingPublic, protectedDetail, publicDetail } from '../lib/joining'
import { readableNow, type PublicRead } from '../lib/public_reading'
import { enterKey } from '../lib/keys'
import { hasBit } from '../lib/perms'
import { ALL_PERMS, Perm, hasPerm } from '../lib/types'
import type { Category, Channel, ConfirmChoice, Member, ServerDetail } from '../lib/types'
import { UserAvatar } from './user_avatar'
import { PermChecks, SlowmodeField } from './settings_fields'
import { passwordName } from './server_access'
import { MEMBER_SEARCH_PERMS } from '../lib/member_filters'
import { WidgetSettings } from './widget_settings'
import { HostedRules } from './perm_dialog'
import { MemberSearchField, useMemberSearch } from './member_search'
import { ServerColorsField } from './server_colors_field'
import { PlaceProvider } from '../lib/place/react'
import { ProfilesModeField } from './server_profile_dialog'
import { useShownMembers } from './shown_user'
import { ServerUploadExpiry } from './upload_expiry'
import { TopicEditor } from './channel_topic'
import { Row, Stack, Surface, Inset } from './layout'
import { serverCalled } from '../lib/names'
import { Dialog, FieldError, Sentinel, fieldCls, sectionCls, useOwnServer } from './ui'
import { LabelText } from './instance_badge'
import { ServerSettingsPage } from './server_settings_page'
import { HostedServer } from '../lib/place/place'
import { type ServerSettingsSection } from '../lib/server_settings_sections'
import { Button } from './controls'

function LockedNote() {
  return (
    <p className="text-xs text-on-surface-variant">
      This admin has permissions you don&apos;t have. You can take permissions away, but you can
      only give permissions you have.
    </p>
  )
}

function CategoryControls({
  server,
  category,
  synced,
}: {
  server: string
  category: Category
  synced: number
}) {
  const [open, setOpen] = useState(false)
  return (
    <Surface data-category={category.id} pad="sm" gap="xs" tone="plain" radius="lg">
      <Row gap="md" wrap>
        <span className="min-w-0 flex-1 truncate text-sm font-medium">{category.name}</span>
        <span className="text-xs text-on-surface-variant">
          {synced === 1 ? '1 synced channel' : `${synced} synced channels`}
        </span>
        <Button onClick={() => setOpen(!open)} aria-expanded={open}>
          {open ? 'Hide permissions' : 'Permissions'}
        </Button>
      </Row>
      {open && <HostedRules server={server} target={{ category }} />}
    </Surface>
  )
}

function ChannelSlowmode({ channel, refresh }: { channel: Channel; refresh?: () => void }) {
  const {
    lifetime: { inSession },
  } = useAccount()
  const setSlowmode = useStore(s => s.setSlowmode)
  return (
    <SlowmodeField
      current={channel.slowmode_seconds}
      onApply={n => void setSlowmode(channel.id, n).then(inSession(() => refresh?.()))}
    />
  )
}

function CategoryCreator({ server }: { server: string }) {
  const createCategory = useStore(s => s.createCategory)
  const [name, setName] = useState('')
  const trimmed = name.trim()
  const create = () => {
    if (!trimmed) return
    setName('')
    void createCategory(server, trimmed)
  }
  return (
    <Surface pad="sm" tone="plain" radius="none">
      <Row gap="sm" wrap>
        <input
          value={name}
          maxLength={NAME_MAX}
          onChange={e => setName(e.target.value)}
          onKeyDown={e => {
            if (enterKey(e)) create()
          }}
          placeholder="Category name"
          aria-label="Category name"
          className={`${fieldCls} min-w-40 flex-1`}
        />
        <Button onClick={create} disabled={!trimmed}>
          Create category
        </Button>
      </Row>
    </Surface>
  )
}

export function ChannelControls({
  server,
  channel,
  refresh,
  lead,
}: {
  server: string
  channel: Channel
  refresh?: () => void
  lead?: ReactNode
}) {
  const {
    store,
    lifetime: { inSession },
  } = useAccount()
  const [open, setOpen] = useState(false)
  const [topicOpen, setTopicOpen] = useState(false)
  return (
    <Surface pad="sm" gap="xs" tone="plain" radius="lg">
      <Row gap="sm" wrap>
        {lead ?? (
          <span className="flex min-w-0 flex-1 basis-full text-sm sm:basis-0">
            <Row as="span" gap="xs" place="flex-1">
              {channel.kind === 'voice' ? (
                <Volume2 size={14} className="shrink-0 text-on-surface-variant" />
              ) : (
                <Hash size={14} className="shrink-0 text-on-surface-variant" />
              )}
              <span className="truncate">{channel.name}</span>
              {channel.restrict_view && (
                <span
                  title="Private channel"
                  aria-label="Private channel"
                  role="img"
                  className="flex shrink-0 text-on-surface-variant"
                >
                  <Lock size={12} />
                </span>
              )}
            </Row>
          </span>
        )}
        <label className="flex min-h-11 cursor-pointer items-center text-sm">
          <Row as="span" gap="xs">
            <input
              type="checkbox"
              className="cursor-pointer accent-primary"
              checked={channel.sensitive === true}
              onChange={() =>
                void store
                  .getState()
                  .setChannelSensitive(server, channel.id, !channel.sensitive)
                  .then(inSession(() => refresh?.()))
              }
            />
            Sensitive channel
          </Row>
        </label>
        {channel.kind === 'text' && (
          <label className="flex min-h-11 cursor-pointer items-center text-sm">
            <Row as="span" gap="xs">
              <input
                type="checkbox"
                className="cursor-pointer accent-primary"
                checked={channel.text_only === true}
                onChange={() =>
                  void store
                    .getState()
                    .setChannelTextOnly(server, channel.id, !channel.text_only)
                    .then(inSession(() => refresh?.()))
                }
              />
              Text only
            </Row>
          </label>
        )}
        {channel.kind === 'text' && <ChannelSlowmode channel={channel} refresh={refresh} />}
        <Button onClick={() => setTopicOpen(!topicOpen)} aria-expanded={topicOpen}>
          {topicOpen ? 'Hide topic' : 'Topic'}
        </Button>
        <Button onClick={() => setOpen(!open)}>{open ? 'Hide permissions' : 'Permissions'}</Button>
      </Row>
      {topicOpen && <TopicEditor server={server} channel={channel} refresh={refresh} />}
      {open && <HostedRules server={server} target={{ channel }} refresh={refresh} />}
    </Surface>
  )
}

interface OptionChoice extends ConfirmChoice {
  option?: { label: string; detail: string }
}

export const WITH_OPTION = '+option'

export const keepGuestsChoices = (choices: ConfirmChoice[], changed: boolean): OptionChoice[] =>
  changed
    ? choices.map(c =>
        c.value === 'keep'
          ? {
              ...c,
              option: {
                label: 'Also keep guest access',
                detail: 'Guests who entered the old password can keep viewing.',
              },
            }
          : c
      )
    : choices

export function ServerPasswordField({
  server,
  hasPassword,
  canRemove,
  publicRead,
  refresh,
}: {
  server: string
  hasPassword: boolean
  canRemove: boolean
  publicRead: PublicRead
  refresh?: () => void
}) {
  const account = useAccount()
  const {
    lifetime: { inSession },
  } = account
  const askConfirm = useStore(s => s.askConfirm)
  const siteAdmin = useStore(s => s.me?.is_site_admin ?? false)
  const settings = useStore(s => s.settings)
  const publicReadable = readableNow(publicRead, false, settings)
  const [password, setPassword] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState<string | null>(null)
  return (
    <>
      <p className={sectionCls}>Password</p>
      <Stack gap="xs">
        <Row
          as="form"
          gap="sm"
          align="stretch"
          onSubmit={e => {
            e.preventDefault()
            const next = password.trim()
            setError(null)
            setDone(null)
            const prompt = passwordPrompt(
              hasPassword,
              next,
              canRemove,
              siteAdmin,
              false,
              goingPublic(settings, publicReadable)
            )
            const changed = hasPassword && next !== ''
            askConfirm({
              ...prompt,
              choices: keepGuestsChoices(prompt.choices, changed),
              action: choice => {
                const members = choice.startsWith('remove') ? 'remove' : 'keep'
                const keepGuests = choice === `keep${WITH_OPTION}`
                sendTo(
                  account,
                  ask.updateServer(server, { password: next, members, keep_guests: keepGuests })
                ).then(
                  inSession(res => {
                    setPassword('')
                    const guests =
                      changed && members === 'keep'
                        ? keepGuests
                          ? ' Guests kept access.'
                          : ' Guests lost access.'
                        : ''
                    setDone(passwordDone(prompt.confirm, members, res.removed, res.kept) + guests)
                    refresh?.()
                  }),
                  (err: unknown) => setError(errorText(err))
                )
              },
            })
          }}
        >
          <input
            type="password"
            value={password}
            onChange={e => {
              setPassword(e.target.value)
              setDone(null)
            }}
            placeholder={hasPassword ? 'New password (blank clears)' : 'Set a join password'}
            className={fieldCls}
          />
          <Button
            variant="filled"
            size="md"
            type="submit"
            disabled={!password.trim() && !hasPassword}
          >
            {password.trim() ? 'Set' : hasPassword ? 'Clear' : 'Set'}
          </Button>
        </Row>
        <FieldError message={error} />
        {done && (
          <p role="status" className="text-xs text-on-surface">
            {done}
          </p>
        )}
        <p className="text-xs text-on-surface-variant">
          {hasPassword
            ? protectedDetail(settings, readableNow(publicRead, true, settings))
            : publicDetail(settings, publicReadable)}
        </p>
      </Stack>
    </>
  )
}

export function ServerAppearance({
  server,
  detail: fetched,
  refresh,
}: {
  server: string
  detail?: ServerDetail
  refresh?: () => void
}) {
  const account = useAccount()
  const {
    lifetime: { inSession },
  } = account
  const detail = useStore(s => s.servers[server]) ?? fetched
  const showGear = useStore(s => serverAdminPerms(s, server) !== 0n)
  const own = useOwnServer(server)
  if (!detail) return null
  const rchat = server === 'rchat'
  return (
    <ServerColorsField
      head={{
        name: serverCalled(detail.display_name, own),
        logo: rchat,
        peer: false,
        stored: false,
        line: null,
        canInvite: false,
        canSet: showGear,
      }}
      preview={detail.channels
        .filter(c => c.kind === 'text')
        .slice(0, 2)
        .map(c => c.name)}
      saved={{ banner: detail.banner_color ?? null, name: detail.name_color ?? null }}
      nameEditable={!rchat}
      save={change =>
        sendTo(
          account,
          ask.updateServer(server, {
            ...('banner' in change ? { banner_color: change.banner } : {}),
            ...('name' in change ? { name_color: change.name } : {}),
          })
        ).then(
          inSession(() => refresh?.()),
          (err: unknown) => {
            throw new Error(errorText(err))
          }
        )
      }
    />
  )
}

// The About section for a hosted server.

export function AdminPermsEditor({
  server,
  username,
  perms,
  refresh,
  limit,
}: {
  server: string
  username: string
  perms: bigint
  refresh?: () => void
  limit?: bigint
}) {
  const {
    lifetime: { inSession },
  } = useAccount()
  const setAdminPerms = useStore(s => s.setAdminPerms)
  const [lastBlocked, setLastBlocked] = useState(false)
  const value = adminMask(perms)
  return (
    <Stack gap="xs">
      <PermChecks
        items={PERM_ITEMS}
        value={value}
        allowed={
          limit === undefined
            ? undefined
            : v => v === 0n || canSetAdminPerms(limit, false, perms, v)
        }
        onChange={v => {
          setLastBlocked(v === 0n)
          if (v !== 0n)
            void setAdminPerms(server, username, v === ALL_PERMS ? 0n : v).then(
              inSession(() => refresh?.())
            )
        }}
      />
      {lastBlocked && (
        <p className="text-xs text-on-surface-variant">
          An admin keeps at least one permission. To take every permission away, remove them as
          admin instead.
        </p>
      )}
      {limit !== undefined && !canGrant(limit, false, value) && <LockedNote />}
    </Stack>
  )
}

export function ConfirmDialog() {
  const request = useStore(s => s.confirm)
  const seq = useStore(s => s.confirmSeq)
  const closeConfirm = useStore(s => s.closeConfirm)
  if (!request) return null
  return <ConfirmBody key={seq} request={request} onClose={closeConfirm} />
}

function ConfirmBody({ request, onClose }: { request: ConfirmRequest; onClose: () => void }) {
  const { title, body, confirm, action, choices } = request
  const name = useId()
  const [choice, setChoice] = useState(choices?.[0]?.value ?? '')
  const [reason, setReason] = useState('')
  const [optionOn, setOptionOn] = useState(false)
  const picked: OptionChoice | undefined = choices?.find(c => c.value === choice)
  const danger = picked?.danger ?? true
  return (
    <Dialog title={title} onClose={onClose} layer="confirm">
      <Stack gap="xl">
        <Stack gap="lg">
          <p className="text-sm text-on-surface-variant">
            <LabelText text={body} name={request.bodyName} />
          </p>
          {choices && (
            <Stack as="fieldset" gap="sm">
              <legend className="sr-only">{title}</legend>
              {choices.map((c: OptionChoice) => (
                <div
                  key={c.value}
                  className={`rounded-xl border ${
                    c.value === choice
                      ? 'border-primary bg-surface-container-highest'
                      : 'border-outline-variant hover:bg-surface-container-highest'
                  }`}
                >
                  <Surface
                    as="label"
                    pad="md"
                    inset="bar"
                    gap="md"
                    row
                    tone="plain"
                    radius="none"
                    align="stretch"
                    look="cursor-pointer"
                  >
                    <input
                      type="radio"
                      name={name}
                      value={c.value}
                      checked={c.value === choice}
                      onChange={() => setChoice(c.value)}
                      className="shrink-0 accent-primary"
                    />
                    <span className="min-w-0">
                      <span className="block text-sm font-medium text-on-surface">{c.label}</span>
                      <span className="block text-xs text-on-surface-variant">{c.detail}</span>
                    </span>
                  </Surface>
                  {c.option && c.value === choice && (
                    <Inset
                      as="label"
                      row
                      pad="md"
                      inset="bar"
                      gap="md"
                      align="stretch"
                      border="top"
                      look="cursor-pointer"
                    >
                      <input
                        type="checkbox"
                        checked={optionOn}
                        onChange={e => setOptionOn(e.target.checked)}
                        className="shrink-0 accent-primary"
                      />
                      <span className="min-w-0">
                        <span className="block text-sm text-on-surface">{c.option.label}</span>
                        <span className="block text-xs text-on-surface-variant">
                          {c.option.detail}
                        </span>
                      </span>
                    </Inset>
                  )}
                </div>
              ))}
            </Stack>
          )}
        </Stack>
        {request.reason && (
          <Stack as="label" gap="2xs">
            <span className="text-sm text-on-surface-variant">Reason</span>
            <input
              value={reason}
              onChange={e => setReason(e.target.value)}
              maxLength={REASON_MAX}
              placeholder="Optional"
              aria-label="Reason"
              className={`${fieldCls} w-full`}
            />
          </Stack>
        )}
        <Row gap="sm" justify="end">
          <Button autoFocus onClick={onClose}>
            Cancel
          </Button>
          <Button
            variant={danger ? 'filled-danger' : 'filled'}
            size="md"
            onClick={() => {
              onClose()
              action(
                optionOn && picked?.option ? `${choice}${WITH_OPTION}` : choice,
                request.reason ? reason.trim() || undefined : undefined
              )
            }}
          >
            {confirm}
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

export default function ServerSettings() {
  const dialog = useStore(s => s.activeDialog)
  return dialog?.kind === 'server_settings' ? (
    <Settings key={dialog.server} server={dialog.server} section={dialog.section ?? null} />
  ) : null
}

// What members may set in their own profile of the server. For people with Manage server, while
// the site has server profiles on.
function ServerProfilesSetting({ server }: { server: string }) {
  const account = useAccount()
  const mode = useStore(s => s.servers[server]?.profiles_mode ?? 'all')
  const on = useStore(s => s.settings.server_profiles !== false)
  if (!on) return null
  return (
    <ProfilesModeField
      mode={mode}
      onChange={next => sendTo(account, ask.updateServer(server, { profiles_mode: next }))}
    />
  )
}

// `section`: the section to open, as the overlay asks; null opens the list on phones and the first
// section on wide screens.
function Settings({ server, section }: { server: string; section: ServerSettingsSection | null }) {
  const acct = useAccount()

  const {
    store,
    lifetime: { inSession },
  } = useAccount()
  const { revokeAdminFor } = store.menu
  const detail = useStore(s => s.servers[server])
  const me = useStore(s => s.me)
  const perms = useStore(s => serverAdminPerms(s, server))
  const cache = useStore(s => s.members[server])
  const loadMembers = useStore(s => s.loadMembers)
  const grantAdmin = useStore(s => s.grantAdmin)
  const openDialog = useStore(s => s.openDialog)
  const [editingAdmin, setEditingAdmin] = useState<string | null>(null)
  const [q, setQ] = useState('')
  // Member rows lead with the name the server shows, the username after it.
  const shownOf = useShownMembers(server)
  const canAssign = hasPerm(perms, Perm.AssignRoles)
  const canAdmin = hasPerm(perms, Perm.ManageAdmins)
  const canSearch = hasBit(perms, MEMBER_SEARCH_PERMS)
  const siteAdmin = me?.is_site_admin ?? false
  const limit = siteAdmin ? undefined : perms
  const promote = canPromote(perms, siteAdmin)
  const found = useMemberSearch(server, q, false, !canSearch)
  const adminList = useMemberSearch(server, q, true, canAdmin)
  const reloadFound = found.reload
  const reloadAdmins = adminList.reload
  const reloadBoth = useCallback(() => {
    reloadFound()
    reloadAdmins()
    void loadMembers(server, true)
  }, [reloadFound, reloadAdmins, loadMembers, server])
  const adminTick = useStore(s => s.adminChanges[server] ?? 0)
  const seenTick = useRef(adminTick)
  useEffect(() => {
    if (adminTick === seenTick.current) return
    seenTick.current = adminTick
    reloadFound()
    reloadAdmins()
  }, [adminTick, reloadFound, reloadAdmins])
  useEffect(() => {
    void loadMembers(server)
  }, [server, loadMembers])
  const more = useCallback(() => void loadMembers(server), [server, loadMembers])
  if (!detail || !me || perms === 0n) return null
  const loaded = cache?.list ?? []
  const admins = adminList.list
  const others = (found.active ? found.list : loaded).filter(m => !canAdmin || !m.is_admin)

  const rolesButton = (m: Member) =>
    canAssign && changeableRoles(store.getState(), server, m.username).length > 0 ? (
      <Button
        onClick={e =>
          openChoiceMenu(
            e.clientX,
            e.clientY,
            'member_roles',
            {
              kind: 'member',
              user: m,
              server,
              where: 'list',
            },
            {},
            acct
          )
        }
      >
        Roles
      </Button>
    ) : null

  const memberRow = (m: Member, action: ReactNode, extra?: ReactNode) => (
    <Surface key={m.username} pad="sm" gap="xs" tone="plain" radius="lg">
      <Row gap="sm">
        <UserAvatar person={shownOf(m)} size={28} />
        <span className="min-w-0 flex-1">
          <Name of={personName(shownOf(m))} withUsername look="block truncate text-sm" />
          {m.joined_via && (
            <span className="block truncate text-xs text-on-surface-variant">
              Joined with: {passwordName(m.joined_via.label)}
            </span>
          )}
        </span>
        {rolesButton(m)}
        {action}
      </Row>
      {extra}
    </Surface>
  )

  const body: Partial<Record<ServerSettingsSection, () => ReactNode>> = {
    overview: () => (
      <>
        <OverviewSection place={HostedServer.open(acct, server)} />
        <ServerAppearance server={server} />
        <ServerStorage server={server} />
      </>
    ),
    widgets: () => <WidgetSettings server={server} channels={detail.channels} />,
    uploads: () => <ServerUploadExpiry server={server} />,
    profiles: () => <ServerProfilesSetting server={server} />,
    channels: () => (
      <>
        <CategoryCreator server={server} />
        {(detail.categories ?? []).map(cat => (
          <CategoryControls
            key={cat.id}
            server={server}
            category={cat}
            synced={detail.channels.filter(c => c.category_id === cat.id && c.perm_sync).length}
          />
        ))}
        {detail.channels.map(c => (
          <ChannelControls key={c.id} server={server} channel={c} />
        ))}
      </>
    ),
    members: () => (
      <>
        {canAdmin && (
          <>
            <p className={sectionCls}>Admins</p>
            <Stack gap="sm">
              <MemberSearchField
                value={q}
                onChange={setQ}
                placeholder={canSearch ? 'Search admins' : undefined}
              />
              <Stack gap="none">
                {admins.map(m =>
                  memberRow(
                    m,
                    <>
                      <Button
                        onClick={() =>
                          setEditingAdmin(editingAdmin === m.username ? null : m.username)
                        }
                      >
                        Perms
                      </Button>
                      <span
                        title={
                          limit !== undefined &&
                          !canRevoke(limit, false, m.perms, rolePerms(m, detail.roles))
                            ? REVOKE_RAISES
                            : undefined
                        }
                      >
                        <Button
                          variant="danger"
                          onClick={() => revokeAdminFor(server, m.username, reloadBoth)}
                          disabled={
                            limit !== undefined &&
                            !canRevoke(limit, false, m.perms, rolePerms(m, detail.roles))
                          }
                        >
                          Remove
                        </Button>
                      </span>
                    </>,
                    editingAdmin === m.username && (
                      <Inset pad="2xl" inset="sides">
                        <AdminPermsEditor
                          server={server}
                          username={m.username}
                          perms={m.perms}
                          limit={limit}
                        />
                      </Inset>
                    )
                  )
                )}
                {adminList.hasMore && (
                  <Sentinel key={`a${admins.length}`} onVisible={adminList.more} />
                )}
              </Stack>
            </Stack>
          </>
        )}
        {canSearch ? (
          <>
            <p className={sectionCls}>Members</p>
            <MemberSearchSection place={HostedServer.open(acct, server)} />
          </>
        ) : (
          canAdmin && (
            <>
              <p className={sectionCls}>Members</p>
              {others.length ? (
                others.map(m =>
                  memberRow(
                    m,
                    promote && (
                      <Button
                        onClick={() =>
                          void grantAdmin(server, m.username).then(inSession(reloadBoth))
                        }
                      >
                        Make Admin
                      </Button>
                    )
                  )
                )
              ) : (
                <Surface pad="sm" inset="bar" tone="plain" radius="none">
                  <p className="text-sm text-on-surface-variant">
                    {found.active
                      ? found.loading
                        ? 'Searching…'
                        : 'No matching members.'
                      : 'Everyone here is an admin.'}
                  </p>
                </Surface>
              )}
              {found.active
                ? found.hasMore && <Sentinel key={`q${found.list.length}`} onVisible={found.more} />
                : (cache?.hasMore ?? false) && <Sentinel key={loaded.length} onVisible={more} />}
            </>
          )
        )}
      </>
    ),
    integrations: () => (
      <>
        <Row gap="md" wrap>
          <p className="min-w-48 flex-1 text-xs text-on-surface-variant">
            Webhooks post into channels from scripts and services, or send this server&apos;s events
            to a URL.
          </p>
          <Button onClick={() => openDialog({ kind: 'webhooks', server })}>Webhooks</Button>
        </Row>
      </>
    ),
    audit: () => (
      <>
        <Row gap="md" wrap>
          <p className="min-w-48 flex-1 text-xs text-on-surface-variant">
            See who changed what in this server over the last 90 days.
          </p>
          <Button onClick={() => openDialog({ kind: 'audit_log', server })}>Open audit log</Button>
        </Row>
      </>
    ),
  }
  return (
    <PlaceProvider place={HostedServer.open(acct, server)}>
      <ServerSettingsPage
        first={section}
        render={id =>
          sharedSection(HostedServer.open(acct, server), id) ??
          body[id as ServerSettingsSection]?.() ??
          null
        }
        actor={<ViewActorTag header />}
      />
    </PlaceProvider>
  )
}
