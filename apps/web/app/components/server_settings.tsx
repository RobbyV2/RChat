'use client'
import { ask, sendTo } from '../lib/asks'

import { ServerApplications } from './settings/developer/servers'
import { Workspace } from './apps/workspace'
import { sharedSection } from './settings_sections'
import { OverviewSection } from './overview_section'
import { MemberSearchSection } from './member_search_section'
import { personName } from '../lib/names'
import { Name } from './name'
import { ViewActorTag } from './view_actor'
import { canRemoveRequirement } from '../lib/selectors'
import { ServerSafety } from './server_safety'
import { ServerStorage } from './server_storage'
import { useAccount } from '../lib/client/react'
import { fieldLabelLook } from '../lib/controls'

import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from 'react'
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
  ADMIN_PERM_ITEMS,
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
import { hasBit } from '../lib/perms'
import { ALL_PERMS, Perm, hasPerm } from '../lib/types'
import type { ConfirmChoice, Member, ServerDetail } from '../lib/types'
import { UserAvatar } from './user_avatar'
import { PermChecks } from './settings_fields'
import { confirmReuse, joinedWithText } from '../lib/passwords'
import { MEMBER_SEARCH_PERMS } from '../lib/member_filters'
import { WidgetSettings } from './widget_settings'
import { MemberSearchField, useMemberSearch } from './member_search'
import { ServerColorsField } from './server_colors_field'
import { PlaceProvider } from '../lib/place/react'
import { ProfilesModeField } from './server_profile_dialog'
import { useShownMembers } from './shown_user'
import { Row, Stack, Surface, Inset } from './layout'
import { serverCalled } from '../lib/names'
import { Dialog, FieldError, Sentinel, sectionCls, useOwnServer, DialogActions } from './ui'
import { LabelText } from './instance_badge'
import { ServerSettingsPage } from './server_settings_page'
import { ServerFederationSettings } from './remote/settings'
import { HostedServer } from '../lib/place/place'
import { type ServerSettingsSection } from '../lib/server_settings_sections'
import { Button, CheckRow, RadioRow, TextField } from './controls'
import { ops } from '../lib/asks'

function LockedNote() {
  return (
    <p className="text-xs text-on-surface-variant">
      This admin has permissions you don&apos;t have. You can take permissions away, but you can
      only give permissions you have.
    </p>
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
                confirmReuse(askConfirm, reuse_id =>
                  sendTo(
                    account,
                    ask.call(ops.update_server, {
                      path: { name: server },
                      body: { password: next, members, keep_guests: keepGuests, reuse_id },
                    })
                  )
                ).then(
                  inSession(res => {
                    if (!res) return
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
          <TextField
            type="password"
            value={password}
            onChange={e => {
              setPassword(e.target.value)
              setDone(null)
            }}
            placeholder={hasPassword ? 'New password (blank clears)' : 'Set a join password'}
            named="outside"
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
        createdAt: null,
        members: 0,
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
          ask.call(ops.update_server, {
            path: { name: server },
            body: {
              ...('banner' in change ? { banner_color: change.banner } : {}),
              ...('name' in change ? { name_color: change.name } : {}),
            },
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
        items={ADMIN_PERM_ITEMS}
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
  const cancel = () => {
    request.onCancel?.()
    onClose()
  }
  const name = useId()
  const [choice, setChoice] = useState(choices?.[0]?.value ?? '')
  const [reason, setReason] = useState('')
  const [optionOn, setOptionOn] = useState(false)
  const [remember, setRemember] = useState(false)
  const picked: OptionChoice | undefined = choices?.find(c => c.value === choice)
  const danger = picked?.danger ?? !request.remember
  return (
    <Dialog title={title} onClose={cancel} layer="confirm">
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
                  className={`overflow-hidden rounded-xl ${
                    c.value === choice
                      ? 'edge-primary bg-surface-container-highest'
                      : 'edge-outline-variant hover:bg-surface-container-highest'
                  }`}
                >
                  <RadioRow
                    name={name}
                    value={c.value}
                    checked={c.value === choice}
                    onChange={() => setChoice(c.value)}
                    label={<span className="font-medium">{c.label}</span>}
                    line={c.detail}
                  />
                  {c.option && c.value === choice && (
                    <Inset pad="none" border="top">
                      <CheckRow
                        checked={optionOn}
                        onChange={setOptionOn}
                        label={c.option.label}
                        line={c.option.detail}
                      />
                    </Inset>
                  )}
                </div>
              ))}
            </Stack>
          )}
        </Stack>
        {request.remember && (
          <CheckRow checked={remember} onChange={setRemember} label={request.remember} />
        )}
        {request.reason && (
          <Stack as="label" gap="2xs">
            <span className="text-sm text-on-surface-variant">Reason</span>
            <TextField
              value={reason}
              onChange={e => setReason(e.target.value)}
              maxLength={REASON_MAX}
              placeholder="Optional"
              label="Reason"
              labelShown={false}
            />
          </Stack>
        )}
        <DialogActions onCancel={cancel} size="md" focus>
          <Button
            variant={danger ? 'filled-danger' : 'filled'}
            size="md"
            onClick={() => {
              onClose()
              const selected = optionOn && picked?.option ? `${choice}${WITH_OPTION}` : choice
              const why = request.reason ? reason.trim() || undefined : undefined
              if (request.remember) action(selected, why, remember)
              else action(selected, why)
            }}
          >
            {confirm}
          </Button>
        </DialogActions>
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
      onChange={next =>
        sendTo(
          account,
          ask.call(ops.update_server, { path: { name: server }, body: { profiles_mode: next } })
        )
      }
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
  const recover = useStore(s => canRemoveRequirement(s, server))
  if (!detail || !me || (perms === 0n && !recover)) return null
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
      <Row gap="sm" wrap lineGap="2xs">
        <Row gap="sm" place="grow basis-40">
          <UserAvatar person={shownOf(m)} size={28} />
          <span className="min-w-0 flex-1">
            <Name
              of={personName(shownOf(m))}
              withUsername
              fit="line"
              look="block truncate text-sm"
            />
            {m.joined_via && (
              <span className="block truncate text-xs text-on-surface-variant">
                {joinedWithText(m.joined_via)}
              </span>
            )}
          </span>
        </Row>
        <Row gap="xs" wrap lineGap="none" justify="end" place="ml-auto" look="empty:hidden">
          {rolesButton(m)}
          {action}
        </Row>
      </Row>
      {extra}
    </Surface>
  )

  const body: Partial<Record<ServerSettingsSection, () => ReactNode>> = {
    federation: () => <ServerFederationSettings server={server} perms={perms} />,
    safety: () => <ServerSafety detail={detail} />,
    applications: () => <ServerApplications name={server} />,
    workspace_apps: () => <Workspace server={server} />,
    overview: () => (
      <>
        <OverviewSection place={HostedServer.open(acct, server)} />
        <ServerAppearance server={server} />
        <ServerStorage server={server} />
      </>
    ),
    widgets: () => <WidgetSettings place={HostedServer.open(acct, server)} />,
    profiles: () => <ServerProfilesSetting server={server} />,
    members: () => (
      <>
        {canAdmin && (
          <Stack gap="sm">
            <p className={fieldLabelLook}>Admins</p>
            <MemberSearchField
              value={q}
              onChange={setQ}
              placeholder={canSearch ? 'Search admins' : undefined}
            />
            <Stack gap="none" look="empty:hidden">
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
                    <AdminPermsEditor
                      server={server}
                      username={m.username}
                      perms={m.perms}
                      limit={limit}
                    />
                  )
                )
              )}
              {adminList.hasMore && (
                <Sentinel key={`a${admins.length}`} onVisible={adminList.more} />
              )}
            </Stack>
          </Stack>
        )}
        {canSearch ? (
          <Stack gap="sm">
            <p className={fieldLabelLook}>Members</p>
            <MemberSearchSection place={HostedServer.open(acct, server)} />
          </Stack>
        ) : (
          canAdmin && (
            <Stack gap="sm">
              <p className={fieldLabelLook}>Members</p>
              <Stack gap="none">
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
                  ? found.hasMore && (
                      <Sentinel key={`q${found.list.length}`} onVisible={found.more} />
                    )
                  : (cache?.hasMore ?? false) && <Sentinel key={loaded.length} onVisible={more} />}
              </Stack>
            </Stack>
          )
        )}
      </>
    ),
    integrations: () => (
      <>
        <Row gap="md" wrap>
          <p className="min-w-0 grow basis-48 text-xs text-on-surface-variant">
            Webhooks post into channels from scripts and services, or send this server&apos;s events
            to a URL.
          </p>
          <Button onClick={() => openDialog({ kind: 'webhooks', server })}>Webhooks</Button>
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
