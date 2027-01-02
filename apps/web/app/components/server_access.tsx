'use client'
import { AllowMemberList, useMemberListWrite } from './member_list_switch'
import { ServerVisibilityField } from './server_visibility_field'
import { fieldLabelLook, tooltipText } from '../lib/controls'

import { ask, sendTo } from '../lib/asks'
import { Name, NameInput } from './name'
import { handleName, type Said, unnamed } from '../lib/names'
import { useEffect, useId, useState } from 'react'
import { Check, Copy, Plus } from 'lucide-react'
import { readLocal, writeLocal } from '../lib/instances'
import { errorText, useStore } from '../lib/store'
import { Loaded, useAccountSource, useAccountWork } from './loaded'
import { useAccount } from '../lib/client/react'
import { inviteUrl, shareLink } from '../lib/invite'
import { customCode } from '../lib/invite_rules'
import { isBuiltin } from '../lib/admin_servers'
import { passwordDone, passwordPrompt } from '../lib/rules'
import {
  choiceOf,
  optionOf,
  publicReadingAllowed,
  readingChoices,
  readingLine,
  shownChoice,
  type PublicRead,
  type ReadingChoice,
} from '../lib/public_reading'
import { membersVisibleLine, parseMembersVisible } from '../lib/profile_choice'
import { serverAdminPerms } from '../lib/selectors'
import { Perm, hasPerm } from '../lib/types'
import {
  ACTIVE_MAX,
  EXPIRY_PRESETS,
  STATUS_LABEL,
  USE_PRESETS,
  absoluteTime,
  confirmReuse,
  passwordName,
  passwordWindow,
  countdown,
  customExpiry,
  isClosed,
  keepSecrets,
  parseSecrets,
  parseUses,
  secretFor,
  secretsKey,
  statusAt,
  tickMs,
  toLocalInput,
  useNow,
  usesText,
  withSecret,
  EXPIRY_MAX,
  type SecretBook,
  SHORT_PASSWORD,
  tooShort,
} from '../lib/passwords'
import type {
  CreatedPassword,
  InviteLinkInfo,
  NewPassword,
  PasswordStatus,
  ServerPassword,
  ServerPasswords,
} from '../lib/types'
import { WITH_OPTION, keepGuestsChoices } from './server_settings'
import { GuestChatSwitch, GuestVoiceSwitch } from './guest_switches'
import { Button, IconButton, RadioRow, TextField, Select } from './controls'
import { Row, Stack, Surface, Inset } from './layout'
import { Chips, Dialog, FieldError, fieldCls, DialogActions } from './ui'
import { time } from '../lib/platform/time'
import { copyText } from '../lib/clipboard'
import { useCopied } from '../lib/use_copied'
import { ops } from '../lib/asks'
import { useAction } from './loaded'

const nowSeconds = () => Math.floor(time().now() / 1000)

const readBook = (key: string) => {
  try {
    return parseSecrets(readLocal(key))
  } catch {
    return parseSecrets(null)
  }
}

const saveBook = (key: string, book: SecretBook) =>
  writeLocal(key, Object.keys(book.servers).length ? JSON.stringify(book) : null)

const CHIP = {
  live: 'bg-primary-container text-on-primary-container',
  expired: 'bg-surface-container-highest text-on-surface-variant',
  used_up: 'bg-surface-container-highest text-on-surface-variant',
  revoked: 'bg-error-container text-on-error-container',
} as const satisfies Record<PasswordStatus, string>

function Chip({ status }: { status: PasswordStatus }) {
  return (
    <Inset
      as="span"
      pad="sm"
      inset="chip"
      look={`rounded-full text-2xs leading-4 font-medium ${CHIP[status]}`}
      place="shrink-0"
    >
      {STATUS_LABEL[status]}
    </Inset>
  )
}

function CopyButton<const L extends string>({
  text,
  label,
  disabled,
  why,
}: {
  text: string | null
  label: Said<L>
  disabled?: boolean
  why?: string
}) {
  const [copied, flashCopied] = useCopied()
  const off = disabled || text === null
  return (
    <span title={off ? why : copied ? 'Copied' : label}>
      <IconButton
        icon={copied ? Check : Copy}
        label={label}
        tooltip={copied ? 'Copied' : unnamed(label)}
        size="sm"
        disabled={off}
        onClick={() => {
          if (text) void copyText(text).then(flashCopied)
        }}
        place="disabled:pointer-events-none"
      />
    </span>
  )
}

function PasswordRow({
  server,
  password,
  now,
  secret,
  onRevoke,
}: {
  server: string
  password: ServerPassword
  now: number
  secret: string | null
  onRevoke: () => void
}) {
  const { shareOrigin } = useAccount()
  const status = statusAt(password, now)
  const live = status === 'live'
  const { label, expires_at, max_uses, uses, created_by } = password
  return (
    <div className="rounded-xl hover:bg-surface-container-highest/50">
      <Surface pad="sm" gap="3xs" tone="plain" radius="lg">
        <Row gap="sm" lineGap="2xs" wrap>
          <span
            className={`min-w-0 grow basis-28 truncate text-sm ${label ? 'text-on-surface' : 'text-on-surface-variant italic'}`}
          >
            {passwordName(
              label ??
                (password.kind === 'standing'
                  ? 'Server link'
                  : password.kind === 'link'
                    ? 'Invite link'
                    : null),
              password.id
            )}
          </span>
          <Chip status={status} />
          {(live || status === 'used_up') && (
            <Row gap="xs" place="ml-auto">
              {live && (
                <CopyButton
                  text={secret ? inviteUrl(server, secret, shareOrigin) : null}
                  label="Copy invite link"
                  why="The password is only kept on the device that created it"
                />
              )}
              <Button variant="danger" onClick={onRevoke}>
                Revoke
              </Button>
            </Row>
          )}
        </Row>
        <div className="text-xs text-on-surface-variant">
          <Row gap="md" wrap>
            <span title={max_uses === null ? 'Unlimited uses' : `${max_uses - uses} left`}>
              {usesText(uses, max_uses)}
            </span>
            {expires_at === null ? (
              live && <span>No expiry</span>
            ) : live ? (
              <span {...tooltipText(absoluteTime(expires_at))}>{countdown(expires_at, now)}</span>
            ) : (
              status === 'expired' && <span>Expired {absoluteTime(expires_at)}</span>
            )}
            {created_by && (
              <span>
                by <Name of={handleName(created_by)} />
              </span>
            )}
          </Row>
        </div>
      </Surface>
    </div>
  )
}

function PermanentPassword({
  server,
  id,
  has,
  canRemove,
  refresh,
}: {
  server: string
  id?: number | null
  has: boolean
  canRemove: boolean
  refresh: () => void
}) {
  const account = useAccount()
  const askConfirm = useStore(s => s.askConfirm)
  const siteAdmin = useStore(s => s.me?.is_site_admin ?? false)
  const [password, setPassword] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [done, setDone] = useState<string | null>(null)
  return (
    <Stack gap="xs">
      <p className="text-sm font-medium text-on-surface">
        {id ? passwordName('Server password', id) : 'Permanent password'}
      </p>
      <Row
        as="form"
        gap="sm"
        align="stretch"
        onSubmit={e => {
          e.preventDefault()
          const next = password.trim()
          setError(null)
          setDone(null)
          if (tooShort(next)) return setError(SHORT_PASSWORD)
          const prompt = passwordPrompt(has, next, canRemove, siteAdmin, true)
          const changed = has && next !== ''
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
                    body: {
                      password: next,
                      reuse_id,
                      protected: true,
                      members,
                      keep_guests: keepGuests,
                    },
                  })
                )
              ).then(
                res => {
                  if (!res) return
                  setPassword('')
                  const guests =
                    changed && members === 'keep'
                      ? keepGuests
                        ? ' Guests kept access.'
                        : ' Guests lost access.'
                      : ''
                  setDone(passwordDone(prompt.confirm, members, res.removed, res.kept) + guests)
                  refresh()
                },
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
          autoComplete="new-password"
          label="Permanent password"
          labelShown={false}
          placeholder={has ? 'New password (blank removes it)' : 'Set a permanent password'}
        />
        <Button type="submit" variant="filled" size="md" disabled={!password.trim() && !has}>
          {password.trim() ? (has ? 'Change' : 'Set') : has ? 'Remove' : 'Set'}
        </Button>
      </Row>
      <FieldError message={error} />
      {done && (
        <p role="status" className="text-xs text-on-surface">
          {done}
        </p>
      )}
      <p className="text-xs text-on-surface-variant">
        {has
          ? 'Works until you change or remove it.'
          : 'No permanent password. Only the passwords below let new people in.'}
      </p>
    </Stack>
  )
}

type ExpiryChoice = 'never' | 'custom' | `${number}`
type UsesChoice = 'unlimited' | 'custom' | `${number}`

function NewPasswordDialog({
  server,
  onClose,
  onCreated,
}: {
  server: string
  onClose: () => void
  onCreated: (created: CreatedPassword) => void
}) {
  const account = useAccount()
  const { shareOrigin } = account
  const askConfirm = useStore(s => s.askConfirm)
  const ids = useId()
  const streamer = useStore(s => s.streamer)
  const [label, setLabel] = useState('')
  const [custom, setCustom] = useState(false)
  const [secret, setSecret] = useState('')
  const [expiry, setExpiry] = useState<ExpiryChoice>(`${86400}`)
  const [expiryAt, setExpiryAt] = useState(() => toLocalInput(time().now() + 86400 * 1000))
  const [uses, setUses] = useState<UsesChoice>('unlimited')
  const [usesRaw, setUsesRaw] = useState('3')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [created, setCreated] = useState<CreatedPassword | null>(null)

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.isComposing || account.store.getState().confirm) return
      e.stopPropagation()
      onClose()
    }
    document.addEventListener('keydown', onKey, true)
    return () => document.removeEventListener('keydown', onKey, true)
  }, [account, onClose])

  const submit = () => {
    setError(null)
    const body: NewPassword = {}
    if (label.trim()) body.label = label.trim()
    if (custom) {
      if (!secret.trim()) return setError('Type a password or pick Generate')
      if (tooShort(secret)) return setError(SHORT_PASSWORD)
      body.password = secret.trim()
    }
    if (expiry === 'custom') {
      const picked = customExpiry(expiryAt, time().now())
      if (picked.error !== null) return setError(picked.error)
      body.expires_at = picked.at
    } else if (expiry !== 'never') body.expires_in = Number(expiry)
    if (uses === 'custom') {
      const n = parseUses(usesRaw)
      if (n === null) return setError('Uses must be a whole number from 1 to 10000')
      body.max_uses = n
    } else if (uses !== 'unlimited') body.max_uses = Number(uses)
    setBusy(true)
    confirmReuse(askConfirm, reuse_id =>
      sendTo(
        account,
        ask.call(ops.create_password, { path: { name: server }, body: { ...body, reuse_id } })
      )
    ).then(
      res => {
        setBusy(false)
        if (!res) return
        setCreated(res)
        onCreated(res)
      },
      (err: unknown) => {
        setBusy(false)
        setError(errorText(err))
      }
    )
  }

  const nowMs = time().now()

  return (
    <Dialog
      title={created ? `Password #${created.id} created` : 'New Password'}
      onClose={onClose}
      layer="confirm"
    >
      {created ? (
        <Stack gap="xl">
          <Stack gap="md">
            <p className="text-sm text-on-surface-variant">
              Copy it now. It is not shown again, but this device remembers it for the invite link.
            </p>
            <Row gap="sm">
              <NameInput
                readOnly
                value={created.password}
                aria-label="New password"
                onFocus={e => e.currentTarget.select()}
                className={`${fieldCls} font-mono`}
              />
              <CopyButton text={created.password} label="Copy password" />
              <CopyButton
                text={inviteUrl(server, created.password, shareOrigin)}
                label="Copy invite link"
              />
            </Row>
          </Stack>
          <Row gap="none" justify="end">
            <Button variant="filled" size="md" autoFocus onClick={onClose}>
              Done
            </Button>
          </Row>
        </Stack>
      ) : (
        <Stack
          as="form"
          gap="lg"
          onSubmit={e => {
            e.preventDefault()
            submit()
          }}
        >
          <Stack as="label" gap="2xs">
            <span className="text-xs text-on-surface-variant">Label</span>
            <TextField
              value={label}
              onChange={e => setLabel(e.target.value)}
              maxLength={100}
              placeholder="For example: Friends from school"
              named="outside"
            />
          </Stack>
          <Stack as="fieldset" gap={custom ? 'sm' : '2xs'}>
            <legend className="text-xs text-on-surface-variant">Password</legend>
            <Row gap="none" wrap>
              {(
                [
                  [false, 'Generate'],
                  [true, 'Custom'],
                ] as const
              ).map(([value, text]) => (
                <RadioRow
                  key={text}
                  name={`${ids}pw`}
                  checked={custom === value}
                  onChange={() => setCustom(value)}
                  label={text}
                  place="w-fit"
                />
              ))}
            </Row>
            {custom ? (
              <NameInput
                type={streamer ? 'password' : 'text'}
                value={secret}
                onChange={e => setSecret(e.target.value)}
                maxLength={200}
                autoComplete={streamer ? 'new-password' : 'off'}
                aria-label="Custom password"
                placeholder="At least 8 characters"
                className={`${fieldCls} w-full`}
              />
            ) : (
              <p className="text-xs text-on-surface-variant">
                Four random words, shown once after you create it.
              </p>
            )}
          </Stack>
          <Stack as="label" gap="2xs">
            <span className="text-xs text-on-surface-variant">Expires after</span>
            <Select
              surface="high"
              value={expiry}
              onChange={e => setExpiry(e.target.value as ExpiryChoice)}
              fill
              named="outside"
            >
              <option value="never">Never</option>
              {EXPIRY_PRESETS.map(p => (
                <option key={p.seconds} value={p.seconds}>
                  {p.label}
                </option>
              ))}
              <option value="custom">Custom date and time</option>
            </Select>
          </Stack>
          {expiry === 'custom' && (
            <TextField
              type="datetime-local"
              value={expiryAt}
              min={toLocalInput(nowMs + 60_000)}
              max={toLocalInput(nowMs + EXPIRY_MAX * 1000)}
              onChange={e => setExpiryAt(e.target.value)}
              label="Expiry date and time"
              labelShown={false}
            />
          )}
          <Stack as="label" gap="2xs">
            <span className="text-xs text-on-surface-variant">Max uses</span>
            <Select
              surface="high"
              value={uses}
              onChange={e => setUses(e.target.value as UsesChoice)}
              fill
              named="outside"
            >
              <option value="unlimited">Unlimited</option>
              {USE_PRESETS.map(n => (
                <option key={n} value={n}>
                  {n === 1 ? '1 use' : `${n} uses`}
                </option>
              ))}
              <option value="custom">Custom</option>
            </Select>
          </Stack>
          {uses === 'custom' && (
            <TextField
              inputMode="numeric"
              value={usesRaw}
              onChange={e => setUsesRaw(e.target.value)}
              label="Number of uses"
              labelShown={false}
              placeholder="1 to 10000"
            />
          )}
          <p className="text-xs text-on-surface-variant">
            Each join or guest visit uses it once. Previewing an invite does not.
          </p>
          <FieldError message={error} />
          <DialogActions onCancel={onClose} size="md">
            <Button type="submit" variant="filled" size="md" disabled={busy}>
              {busy ? 'Creating…' : 'Create'}
            </Button>
          </DialogActions>
        </Stack>
      )}
    </Dialog>
  )
}

// "Anyone can read this server": follows the site, on, or off, with what it means right now.
function PublicReading({
  server,
  hasPassword,
  option,
}: {
  server: string
  hasPassword: boolean
  option: PublicRead
}) {
  const account = useAccount()
  const settings = useStore(s => s.settings)
  const [error, setError] = useState<string | null>(null)
  const label = 'Anyone can read this server'
  const pick = (choice: ReadingChoice) => {
    if (choice === choiceOf(option)) return
    void sendTo(
      account,
      ask.call(ops.update_server, {
        path: { name: server },
        body: { public_read: optionOf(choice) },
      })
    ).then(
      () => setError(null),
      (err: unknown) => setError(errorText(err))
    )
  }
  return (
    <Stack gap="xs">
      <p className="text-sm font-medium text-on-surface">{label}</p>
      <Chips
        label={label}
        value={shownChoice(option, settings)}
        options={readingChoices(hasPassword, settings)}
        onChange={pick}
        disabled={!publicReadingAllowed(settings)}
      />
      <p className="text-xs text-on-surface-variant">
        {readingLine(option, hasPassword, settings)}
      </p>
      <FieldError message={error} />
    </Stack>
  )
}

export function GuestParticipation({ server }: { server: string }) {
  const account = useAccount()
  const detail = useStore(s => s.servers[server])
  const site = useStore(s => s.settings)
  const { busy, error, run: runAction } = useAction()
  const pick = (patch: { guest_voice_opt_in?: boolean; guest_chat_opt_in?: boolean }) => {
    void runAction(
      () => sendTo(account, ask.call(ops.update_server, { path: { name: server }, body: patch })),
      { keep: true }
    )
  }
  return (
    <div>
      <div>
        <GuestChatSwitch
          on={detail?.guest_chat === true}
          site={site.guest_chat_enabled}
          disabled={busy || !detail}
          onChange={on => pick({ guest_chat_opt_in: on })}
        />
        <GuestVoiceSwitch
          on={detail?.guest_voice === true}
          site={site.guest_voice_enabled}
          disabled={busy || !detail}
          onChange={on => pick({ guest_voice_opt_in: on })}
        />
      </div>
      <FieldError message={error} />
    </div>
  )
}

// "Members can be seen by people outside this server": on or off.
function MemberPrivacy({ server, visible }: { server: string; visible: boolean }) {
  const account = useAccount()
  return (
    <ServerVisibilityField
      visible={visible}
      hint={membersVisibleLine(visible)}
      set={next =>
        sendTo(
          account,
          ask.call(ops.update_server, { path: { name: server }, body: { members_visible: next } })
        ).then(
          () => null,
          (err: unknown) => errorText(err)
        )
      }
    />
  )
}

// "Allow members to view the member list": the server-wide switch of who sees it. While the site
// has member lists off it shows off and can't change.
export function MemberListSwitch({ server, hide }: { server: string; hide: boolean }) {
  const account = useAccount()
  const { error, busy, run } = useMemberListWrite()
  return (
    <div>
      <div>
        <AllowMemberList
          hide={hide}
          disabled={busy}
          onChange={allow =>
            run(() =>
              sendTo(
                account,
                ask.call(ops.update_server, {
                  path: { name: server },
                  body: { hide_members: !allow },
                })
              )
            )
          }
        />
      </div>
      <FieldError message={error} />
    </div>
  )
}

interface AccessProps {
  server: string
  canSettings: boolean
  canInvites: boolean
  hasPassword: boolean
  canRemove: boolean
  publicRead: PublicRead
  membersVisible: boolean | null
  hideMembers: boolean | null
}

export function ServerAccessSection(props: AccessProps) {
  const { server, hasPassword, canSettings, canInvites } = props
  const [load, source] = useAccountWork(
    (account, signal) => passwordWindow(account, server, signal),
    [server, hasPassword, canSettings, canInvites]
  )
  return (
    <Loaded load={load} what="who can join">
      {data => <AccessBody {...props} data={data} refresh={source.refresh} />}
    </Loaded>
  )
}

function EarlierPasswords({ server, data }: { server: string; data: ServerPasswords }) {
  const account = useAccount()
  const [rows, setRows] = useState(data.earlier ?? [])
  const [before, setBefore] = useState(data.earlier_next)
  const { busy, error, run } = useAction()
  const more = () =>
    void run(async () => {
      const page = await sendTo(
        account,
        ask.call(ops.list_passwords, {
          path: { name: server },
          query: { earlier_before: before },
        })
      )
      setRows(previous => [...previous, ...(page.earlier ?? [])])
      setBefore(page.earlier_next)
    })
  return (
    <details className="text-sm">
      <summary className="cursor-pointer font-medium">Earlier passwords</summary>
      <Stack gap="xs">
        {rows.map(row => (
          <p key={row.id} className="text-xs text-on-surface-variant">
            Server password #{row.id} · {usesText(row.uses, null)} · Ended{' '}
            {absoluteTime(row.revoked_at)}
          </p>
        ))}
        {before && (
          <Button disabled={busy} onClick={more}>
            Show more
          </Button>
        )}
        <FieldError message={error} />
      </Stack>
    </details>
  )
}

function AccessBody({
  data,
  refresh,
  server,
  canSettings,
  canInvites,
  canRemove,
  publicRead,
  membersVisible,
  hideMembers,
}: AccessProps & { data: ServerPasswords; refresh: () => void }) {
  const account = useAccount()
  const { conn: home } = account
  const username = useStore(s => s.me?.username ?? null)
  const key = username && home.scoped(secretsKey(username))
  const askConfirm = useStore(s => s.askConfirm)
  const [error, setError] = useState<string | null>(null)
  const [book, setBook] = useState<SecretBook>(() => (key ? readBook(key) : parseSecrets(null)))
  const [creating, setCreating] = useState(false)

  useEffect(() => {
    if (!canInvites || !key) return
    const now = nowSeconds()
    const live = data.passwords.filter(p => statusAt(p, now) === 'live').map(p => p.id)
    setBook(prev => {
      const next = keepSecrets(prev, server, live)
      if (next !== prev) saveBook(key, next)
      return next
    })
  }, [data, server, key, canInvites])

  const soonest = data.passwords
    .filter(p => p.status === 'live' && p.expires_at !== null)
    .reduce((min, p) => Math.min(min, (p.expires_at ?? 0) - nowSeconds()), Infinity)
  const now = useNow(tickMs(soonest))

  const revoke = (p: ServerPassword) =>
    askConfirm({
      title: 'Revoke Password',
      body: `Revoke "${passwordName(p.label, p.id)}"? Nobody new can join with it and guests who used it lose access. Members stay.`,
      confirm: 'Revoke',
      action: () =>
        void sendTo(
          account,
          ask.call(ops.revoke_password, { path: { name: server, id: p.id } })
        ).then(refresh, (err: unknown) => setError(errorText(err))),
    })

  const live = data.passwords.filter(p => statusAt(p, now) === 'live').length
  const closed = canInvites ? isClosed(data, now) : data.closed

  return (
    <>
      <Stack gap="md">
        {data.protected && (
          <>
            {closed && (
              <Surface role="status" pad="md" gap="3xs" tone="error" radius="lg">
                <p className="text-sm font-medium">Closed: nobody new can join</p>
                <p className="text-xs">
                  Set a permanent password or add a password below to let people in.
                </p>
              </Surface>
            )}
            {canSettings && (
              <PermanentPassword
                server={server}
                has={data.permanent}
                id={data.permanent_id}
                canRemove={canRemove}
                refresh={refresh}
              />
            )}
            {canInvites && (
              <Stack gap="xs">
                <Row gap="sm">
                  <p className="flex-1 text-sm font-medium text-on-surface">
                    Passwords{' '}
                    <span className="text-xs font-normal text-on-surface-variant">
                      {live}/{ACTIVE_MAX} active
                    </span>
                  </p>
                  <Button
                    icon={Plus}
                    onClick={() => setCreating(true)}
                    disabled={live >= ACTIVE_MAX}
                  >
                    New password
                  </Button>
                </Row>
                {data.passwords.length ? (
                  <Stack gap="none">
                    {data.passwords.map(p => (
                      <PasswordRow
                        key={p.id}
                        server={server}
                        password={p}
                        now={now}
                        secret={secretFor(book, server, p.id)}
                        onRevoke={() => revoke(p)}
                      />
                    ))}
                  </Stack>
                ) : (
                  <Surface pad="sm" inset="bar" tone="plain" radius="none">
                    <p className="text-sm text-on-surface-variant">
                      No other passwords. Add temporary passwords or tickets with a use limit.
                    </p>
                  </Surface>
                )}
                <p className="text-xs text-on-surface-variant">
                  Changing the server key revokes extra passwords and invite links.
                </p>
              </Stack>
            )}
          </>
        )}
        {data.permanent_id && !canSettings && (
          <p className="text-sm">Server password #{data.permanent_id}</p>
        )}
        {!!data.earlier?.length && (
          <EarlierPasswords
            key={`${server}-${data.earlier.map(p => p.id).join('-')}`}
            server={server}
            data={data}
          />
        )}
        {canSettings && (
          <>
            <PublicReading server={server} hasPassword={data.protected} option={publicRead} />
            {hideMembers !== null && <MemberListSwitch server={server} hide={hideMembers} />}
            {membersVisible !== null && <MemberPrivacy server={server} visible={membersVisible} />}
            <GuestParticipation server={server} />
          </>
        )}
        <FieldError message={error} />
      </Stack>
      {creating && (
        <NewPasswordDialog
          server={server}
          onClose={() => setCreating(false)}
          onCreated={res => {
            if (key)
              setBook(prev => {
                const next = withSecret(prev, server, res.id, res.password)
                saveBook(key, next)
                return next
              })
            refresh()
          }}
        />
      )}
    </>
  )
}

export function CustomCodeField({
  server,
  current,
  admin = false,
  onChange,
}: {
  server: string
  current?: string
  admin?: boolean
  onChange?: (link: InviteLinkInfo) => void
}) {
  const owner = useAccount()
  const askConfirm = useStore(s => s.askConfirm)
  const [text, setText] = useState(current ?? '')
  const id = useId()
  const { busy, error, run: act, fail } = useAction()
  const checked = text.trim() ? customCode(text) : null
  const update = async (remove: boolean) => {
    if (!remove && (!checked || !('code' in checked))) return
    await act(async () => {
      const result = remove
        ? await sendTo(owner, ask.call(ops.remove_invite_code, { path: { name: server } }))
        : await confirmReuse(askConfirm, reuse_id =>
            sendTo(
              owner,
              admin
                ? ask.call(ops.admin_set_invite_code, {
                    path: { name: server },
                    body: { code: text, reuse_id },
                  })
                : ask.call(ops.set_invite_code, {
                    path: { name: server },
                    body: { code: text, reuse_id },
                  })
            )
          )
      if (!result) return
      setText(result.custom ? result.code : '')
      onChange?.(result)
    })
  }
  return (
    <Stack gap="2xs">
      <label htmlFor={id} className="text-sm">
        Custom code
      </label>
      <Row gap="sm" wrap lineGap="2xs">
        <Row gap="xs" place="grow basis-48" text="sm">
          <span>/i/</span>
          <TextField
            id={id}
            label="Custom code"
            labelShown={false}
            value={text}
            onChange={e => {
              setText(e.target.value)
              fail(null)
            }}
          />
        </Row>
        <Row gap="xs" wrap>
          <Button
            disabled={busy || !checked || !('code' in checked) || checked.code === current}
            onClick={() => void update(false)}
          >
            Save
          </Button>
          {current && !admin && (
            <Button variant="danger" disabled={busy} onClick={() => void update(true)}>
              Remove
            </Button>
          )}
        </Row>
      </Row>
      {checked && 'why' in checked && (
        <p className="text-xs text-on-surface-variant">{checked.text}</p>
      )}
      <FieldError message={error} />
    </Stack>
  )
}

function StandingInvite({
  server,
  manage,
  custom,
}: {
  server: string
  manage: boolean
  custom: boolean
}) {
  const mode = useStore(s => s.servers[server]?.join_mode)
  const [load, source] = useAccountSource(
    () => ask.call(ops.get_standing_invite, { path: { name: server } }),
    [server, mode]
  )
  return (
    <Stack gap="sm">
      <p className={fieldLabelLook}>Server link</p>
      <Loaded load={load} skeleton={null} what="the server link">
        {info => (
          <StandingLink
            server={server}
            manage={manage}
            custom={custom}
            info={info}
            onChange={next => source.change(() => next)}
          />
        )}
      </Loaded>
    </Stack>
  )
}

function StandingLink({
  server,
  manage,
  info,
  custom,
  onChange,
}: {
  server: string
  manage: boolean
  info: InviteLinkInfo | null
  custom: boolean
  onChange: (link: InviteLinkInfo | null) => void
}) {
  const account = useAccount()
  const mode = useStore(s => s.servers[server]?.join_mode)
  const link = shareLink(server, mode, info, account.shareOrigin)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [copied, setCopied] = useState(false)
  const askConfirm = useStore(s => s.askConfirm)
  const change = async (remove: boolean) => {
    setBusy(true)
    setError(null)
    setCopied(false)
    try {
      if (remove) {
        await sendTo(account, ask.call(ops.delete_standing_invite, { path: { name: server } }))
        onChange(null)
      } else {
        const invite = await sendTo(
          account,
          ask.call(ops.make_standing_invite, { path: { name: server } })
        )
        onChange(invite)
      }
    } catch (err) {
      setError(errorText(err))
    } finally {
      setBusy(false)
    }
  }
  const request = (remove: boolean) => {
    if (!link) return void change(false)
    askConfirm({
      title: remove ? 'Revoke invite link' : 'Replace invite link',
      body: 'The current link will stop working. Members who used it stay.',
      confirm: remove ? 'Revoke' : 'Replace',
      action: () => void change(remove),
    })
  }
  return (
    <Stack gap="xs">
      {info?.id && (manage || custom) && (
        <p className="text-sm font-medium">Server link #{info.id}</p>
      )}
      {link && <TextField readOnly value={link} label="Invite link" labelShown={false} />}
      <Row gap="sm" wrap lineGap="2xs" look="empty:hidden">
        {link && (
          <Button onClick={() => void copyText(link).then(setCopied)}>
            {copied ? 'Copied' : 'Copy link'}
          </Button>
        )}
        {manage && (
          <Button disabled={busy} onClick={() => request(false)}>
            {link ? 'Replace link' : 'Create invite link'}
          </Button>
        )}
        {manage && info?.path.startsWith('/i/') && (
          <Button variant="danger" disabled={busy} onClick={() => request(true)}>
            Revoke link
          </Button>
        )}
      </Row>
      {custom && (
        <CustomCodeField
          key={info?.code}
          server={server}
          current={info?.custom ? info.code : undefined}
          onChange={onChange}
        />
      )}
      <FieldError message={error} />
    </Stack>
  )
}

function InviteLinkField({ server, hasPassword }: { server: string; hasPassword: boolean }) {
  const [password, setPassword] = useState('')
  const [copied, setCopied] = useState<string | null>(null)
  const { shareOrigin } = useAccount()
  const link = inviteUrl(server, hasPassword ? password : null, shareOrigin)
  const withPassword = hasPassword && password.trim() !== ''
  return (
    <Stack gap="sm">
      <p className={fieldLabelLook}>Invite</p>
      <Stack gap="xs">
        <Row gap="sm" align="stretch" wrap>
          <NameInput
            readOnly
            value={link}
            aria-label="Invite link"
            onFocus={e => e.currentTarget.select()}
            className={`${fieldCls} basis-48 text-on-surface-variant`}
          />
          <Button
            variant="filled"
            size="md"
            onClick={() => void copyText(link).then(ok => setCopied(ok ? link : null))}
          >
            {copied === link ? 'Copied' : 'Copy'}
          </Button>
        </Row>
        {hasPassword && (
          <TextField
            type="password"
            value={password}
            onChange={e => setPassword(e.target.value)}
            placeholder="Server password (optional)"
            autoComplete="off"
            label="Include the server password in the link"
            labelShown={false}
          />
        )}
        <p className="text-xs text-on-surface-variant">
          {withPassword
            ? 'Anyone with this link joins without typing the password.'
            : hasPassword
              ? 'People with this link are asked for the password. Type it above to include it in the link.'
              : 'Paste this link in a chat to show an invite card.'}
        </p>
      </Stack>
    </Stack>
  )
}

// A hosted server's own ways in besides invite links: its standing invite link or code, and the
// field that hands out its address with a password.
export function HostedInviteLinks({ server }: { server: string }) {
  const detail = useStore(s => s.servers[server])
  const canInvites = useStore(s => hasPerm(serverAdminPerms(s, server), Perm.ManageInvites))
  const custom = useStore(
    s => s.settings.vanity_links === true && hasPerm(serverAdminPerms(s, server), Perm.ManageServer)
  )
  const builtin = useStore(s => isBuiltin(server, s.settings))
  if (!detail || builtin || detail.join_mode === 'closed') return null
  return (
    <>
      <StandingInvite key={server} server={server} manage={canInvites} custom={custom} />
      {detail.join_mode === 'password' && <InviteLinkField server={server} hasPassword />}
    </>
  )
}

// A hosted server's own access settings: passwords, public reading, member privacy and guests.
export function HostedAccess({ server }: { server: string }) {
  const detail = useStore(s => s.servers[server])
  const perms = useStore(s => serverAdminPerms(s, server))
  if (!detail) return null
  const canSettings = hasPerm(perms, Perm.ManageServer)
  if (server === 'rchat')
    return (
      <>
        {canSettings && typeof detail.hide_members === 'boolean' && (
          <MemberListSwitch server={server} hide={detail.hide_members} />
        )}
        <GuestParticipation server={server} />
      </>
    )
  return (
    <ServerAccessSection
      canSettings={canSettings}
      canInvites={hasPerm(perms, Perm.ManageInvites)}
      server={server}
      hasPassword={detail.has_password}
      canRemove={hasPerm(perms, Perm.Kick)}
      publicRead={detail.public_read ?? null}
      membersVisible={parseMembersVisible(detail.members_visible)}
      hideMembers={typeof detail.hide_members === 'boolean' ? detail.hide_members : null}
    />
  )
}
