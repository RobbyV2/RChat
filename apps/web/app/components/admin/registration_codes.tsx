'use client'
import { useEffect, useState } from 'react'
import { Check, Copy, Plus } from 'lucide-react'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useClock, useStore } from '../../lib/client/react'
import { registrationLinks } from '../../lib/registration'
import { registrationCode } from '../../lib/registration_code'
import {
  codeLimits,
  profilePasswords,
  profileServers,
  type AccessProfile,
  type Expiry,
  type RegistrationCode,
  type UseLimit,
} from '../../lib/admin/access'
import { localInput } from '../../lib/scheduled'
import { siteDefaults } from '../../lib/policy'
import { copyText } from '../../lib/clipboard'
import { useCopied } from '../../lib/use_copied'
import { handleName, serverCalled } from '../../lib/names'
import { Name, NameInput, NameSelect } from '../name'
import { Button, Chip, Select, TextField } from '../controls'
import { Covered } from '../covered'
import { ROW_INSET } from '../../lib/layout'
import { Grid, Inset, Row, Stack, Surface } from '../layout'
import { Loaded, More, useAccountSource, useAction, useAccountPages, useRefreshOn } from '../loaded'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, DialogActions, FieldError } from '../ui'
import { MoveAccounts } from './profile_moves'
import { AccessServers, ProfilePick } from './access_fields'

const when = (seconds: number) => new Date(seconds * 1000).toLocaleString()
const status = (row: RegistrationCode) =>
  row.status === 'live'
    ? 'Live'
    : row.status === 'expired'
      ? 'Expired'
      : row.status === 'used_up'
        ? 'Used up'
        : 'Revoked'
type Issued = { code: string; registration: RegistrationCode }

function CopyButton({
  value,
  label,
}: {
  value: string
  label: 'Copy link' | 'Copy app link' | 'Copy code'
}) {
  const [copied, flash] = useCopied()
  return (
    <Button onClick={() => void copyText(value).then(flash)} icon={copied ? Check : Copy}>
      {copied ? 'Copied' : label}
    </Button>
  )
}

export function RegistrationCodeReveal({ issued, close }: { issued: Issued; close: () => void }) {
  const { shareOrigin } = useAccount()
  const links = registrationLinks(shareOrigin, issued.code)
  return (
    <Dialog title="Registration code created" onClose={close}>
      <Stack gap="md">
        <p>This is the only time the code and links are shown. Share them privately.</p>
        <Surface pad="md" gap="sm">
          <Covered what="secret" as="code" look="break-all select-all">
            {issued.code}
          </Covered>
          <Row gap="xs" wrap>
            <CopyButton value={issued.code} label="Copy code" />
            <CopyButton value={links.web} label="Copy link" />
            <CopyButton value={links.app} label="Copy app link" />
          </Row>
        </Surface>
        <CodeSummary row={issued.registration} />
        <Button place="self-end" variant="filled" onClick={close}>
          Done
        </Button>
      </Stack>
    </Dialog>
  )
}

function CodeSummary({ row }: { row: RegistrationCode }) {
  return (
    <Stack gap="2xs" place="min-w-0 flex-1">
      <h3 className="font-medium wrap-anywhere">
        #{row.id} <Covered what="value">{row.label}</Covered>
      </h3>
      <p className="text-sm">
        {status(row)} ·{' '}
        {row.max_uses == null ? row.uses + ' used' : row.uses + ' of ' + row.max_uses + ' used'} ·{' '}
        {row.expires_at ? 'Expires ' + when(row.expires_at) : 'Never expires'}
      </p>
      {row.grants_site_admin && <p className="text-sm text-error">Grants site administration</p>}
    </Stack>
  )
}

function CodeEditor({
  row,
  initialProfile,
  profiles,
  close,
  saved,
}: {
  row?: RegistrationCode
  initialProfile?: number | null
  profiles: AccessProfile[]
  close: () => void
  saved: (issued?: Issued) => void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const clock = useClock()
  const [label, setLabel] = useState(row?.label ?? '')
  const [custom, setCustom] = useState('')
  const [profile, setProfile] = useState(row ? row.profile_id : (initialProfile ?? null))
  const [servers, setServers] = useState<string[]>(row?.servers ?? [])
  const { listed } = profileServers(profiles, profile, [])
  const passwords = profilePasswords(
    profiles,
    profile,
    useStore(s => siteDefaults(s).password_login)
  )
  const outside = !!listed && servers.some(key => !listed.includes(key))
  const [limit, setLimit] = useState<UseLimit>(
    !row || row.max_uses === 1 ? 'one' : row.max_uses == null ? 'unlimited' : 'number'
  )
  const [count, setCount] = useState(String(row?.max_uses ?? 2))
  const [expiry, setExpiry] = useState<Expiry>(row ? (row.expires_at ? 'until' : 'never') : '7')
  const [date, setDate] = useState(row?.expires_at ? localInput(row.expires_at * 1000, true) : '')
  const [explicit, setExplicit] = useState(!!row)
  const { busy, error, run, fail } = useAction()
  const dismiss = () => {
    if (!busy) close()
  }
  function save() {
    if (!current() || busy || outside || !passwords) return
    const code = custom.trim() ? registrationCode(custom) : undefined
    if (code === null) return fail('Use four words from the list or 12 to 200 characters.')
    const limits = codeLimits(
      limit,
      count,
      row?.uses ?? 0,
      expiry,
      date,
      Math.floor(clock.now() / 1000)
    )
    if (limits.error) return fail(limits.error)
    const body = { label: label.trim(), profile_id: profile, servers, ...limits }
    void run(async () => {
      if (row) {
        await sendTo(account, ask.call(ops.edit_registration_code, { path: { id: row.id }, body }))
        if (current()) saved()
      } else {
        const result = await sendTo(
          account,
          ask.call(ops.create_registration_code, { body: { ...body, code } })
        )
        if (current()) saved(result)
      }
    })
  }
  return (
    <Dialog full title={row ? 'Edit registration code' : 'New registration code'} onClose={dismiss}>
      <Stack
        gap="md"
        as="form"
        onSubmit={e => {
          e.preventDefault()
          save()
        }}
      >
        <Stack as="fieldset" disabled={busy} gap="md" place="min-w-0">
          <Stack as="label" gap="xs" text="sm">
            Label (optional)
            <NameInput
              maxLength={100}
              value={label}
              onChange={e => setLabel(e.target.value)}
              autoComplete="off"
            />
          </Stack>
          {!row && (
            <Stack gap="xs">
              <TextField
                type="password"
                label="Custom code (optional)"
                autoComplete="new-password"
                value={custom}
                onChange={e => setCustom(e.target.value)}
              />
              <p className="text-xs text-on-surface-variant">
                Leave blank for a generated four-word code.
              </p>
            </Stack>
          )}
          <ProfilePick profiles={profiles} value={profile} change={setProfile} showJoins />
          {!passwords && (
            <p role="alert" className="text-sm text-error">
              Registration codes need a profile that allows password sign-in.
            </p>
          )}
          <AccessServers
            allowed={listed}
            label="Also join"
            servers={servers}
            change={setServers}
            limit={20}
            disabled={busy}
          />
          {outside && (
            <p role="alert" className="text-sm text-error">
              Remove servers outside the selected profile’s list.
            </p>
          )}
          <Select
            label="Uses"
            value={limit}
            onChange={e => {
              const value = e.target.value as UseLimit
              setLimit(value)
              if (!explicit) setExpiry(value === 'one' ? '7' : 'never')
            }}
          >
            <option value="one" disabled={(row?.uses ?? 0) > 1}>
              One
            </option>
            <option value="number">Set a limit</option>
            <option value="unlimited">No limit</option>
          </Select>
          {limit === 'number' && (
            <TextField
              type="number"
              label="Total uses"
              min={Math.max(1, row?.uses ?? 0)}
              required
              value={count}
              onChange={e => setCount(e.target.value)}
            />
          )}
          <Select
            label="Expires"
            value={expiry}
            onChange={e => {
              setExplicit(true)
              setExpiry(e.target.value as Expiry)
            }}
          >
            <option value="1">In one day</option>
            <option value="7">In seven days</option>
            <option value="30">In 30 days</option>
            <option value="until">On a date</option>
            <option value="never">Never</option>
          </Select>
          {expiry === 'until' && (
            <TextField
              type="datetime-local"
              step={1}
              label="Expiry in local time"
              value={date}
              required
              onChange={e => setDate(e.target.value)}
            />
          )}
        </Stack>
        <FieldError message={error} />
        <DialogActions onCancel={dismiss} wrap>
          <Button type="submit" variant="filled" busy={busy} disabled={outside || !passwords}>
            {row ? 'Save' : 'Create code'}
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}

function Accounts({ id }: { id: number }) {
  const openAdmin = useStore(s => s.openAdmin)
  const [load] = useAccountPages(
    (cursor, signal) =>
      ask.call(ops.registration_accounts, { path: { id }, query: { cursor }, signal }),
    account => account.uid,
    [id]
  )
  return (
    <Loaded load={load} what="accounts" empty="No accounts registered with this code.">
      {pages => (
        <Stack gap="2xs">
          {pages.items.map(a => (
            <Row key={a.uid} gap="sm" wrap>
              <Name of={handleName(a.username)} look="min-w-0 flex-1 truncate" />
              <span className="text-xs">{when(a.created_at)}</span>
              <Button onClick={() => openAdmin('users', a.username)}>View account</Button>
            </Row>
          ))}
          <More pages={pages} />
        </Stack>
      )}
    </Loaded>
  )
}

type Filter = 'Live' | 'Ended' | 'All'
export function CodeList({
  rows,
  fixedProfile,
  profiles,
  edit,
  refresh,
}: {
  rows: RegistrationCode[]
  fixedProfile?: AccessProfile
  profiles: AccessProfile[]
  edit: (row: RegistrationCode) => void
  refresh: () => void
}) {
  const [filter, setFilter] = useState<Filter>('Live')
  const [query, setQuery] = useState('')
  const [byProfile, setByProfile] = useState(
    fixedProfile ? String(fixedProfile.is_default ? 0 : fixedProfile.id) : ''
  )
  const [moving, setMoving] = useState<number | null>(null)
  const [open, setOpen] = useState<number | null>(null)
  const account = useAccount()
  const current = useConfirmation()
  const confirm = useStore(s => s.askConfirm)
  const { busy, run, error } = useAction()
  const shown = rows.filter(
    row =>
      (filter === 'All' || (filter === 'Live') === (row.status === 'live')) &&
      (!byProfile || String(row.profile_id ?? 0) === byProfile) &&
      ('#' + row.id + ' ' + (row.label ?? '')).toLowerCase().includes(query.trim().toLowerCase())
  )
  return (
    <Stack gap="sm">
      <Row gap="xs" wrap role="group" aria-label="Code status">
        {(['Live', 'Ended', 'All'] as const).map(value => (
          <Chip key={value} on={filter === value} onClick={() => setFilter(value)}>
            {value}
          </Chip>
        ))}
      </Row>
      <Grid cols={fixedProfile ? 1 : 'cards'} gap="sm" align="end">
        <Stack gap="xs" as="label" text="sm" place="min-w-0 flex-1">
          Search loaded codes
          <NameInput type="search" value={query} onChange={e => setQuery(e.target.value)} />
        </Stack>
        {!fixedProfile && (
          <Stack gap="xs" as="label" text="sm" place="min-w-0">
            Access profile
            <NameSelect value={byProfile} onChange={e => setByProfile(e.target.value)}>
              <option value="">Any profile</option>
              <option value="0">Default</option>
              {profiles
                .filter(p => !p.is_default)
                .map(p => (
                  <option value={p.id} key={p.id}>
                    {p.name}
                  </option>
                ))}
            </NameSelect>
          </Stack>
        )}
      </Grid>
      <FieldError message={error} />
      {!shown.length && (
        <p className="text-sm text-on-surface-variant">No matching codes on this page.</p>
      )}
      {shown.map(row => {
        const profile = profiles.find(p => p.id === row.profile_id)
        return (
          <Inset {...ROW_INSET} gap="xs" border="bottom" key={row.id} look="wrap-anywhere">
            <CodeSummary row={row} />
            <p className="text-sm text-on-surface-variant">
              {profile ? (
                <Covered what="value">
                  {profile.name}
                  {profile.archived ? ' (archived)' : ''}
                </Covered>
              ) : row.profile_id == null ? (
                'Default'
              ) : (
                'Profile #' + row.profile_id
              )}
              {row.source === 'file'
                ? ' · Set in the config file'
                : row.source === 'console'
                  ? ' · Made on the server'
                  : ''}
            </p>
            <Row gap="xs" wrap>
              <Button
                aria-expanded={open === row.id}
                onClick={() => setOpen(open === row.id ? null : row.id)}
              >
                {open === row.id ? 'Hide details' : 'Details and accounts'}
              </Button>
              {row.source === 'site' && row.status !== 'revoked' && !row.grants_site_admin && (
                <Button disabled={busy} onClick={() => edit(row)}>
                  Edit
                </Button>
              )}
              {row.source !== 'file' && row.status === 'live' && (
                <Button
                  variant="danger"
                  disabled={busy}
                  onClick={() =>
                    confirm({
                      title: 'Revoke this registration code?',
                      body:
                        'Code #' +
                        row.id +
                        ' will stop working immediately. Existing accounts will keep their access.',
                      confirm: 'Revoke',
                      action: () =>
                        void run(async () => {
                          if (!current()) return
                          await sendTo(
                            account,
                            ask.call(ops.revoke_registration_code, { path: { id: row.id } })
                          )
                          if (current()) refresh()
                        }),
                    })
                  }
                >
                  Revoke
                </Button>
              )}
            </Row>
            {open === row.id && (
              <Stack gap="sm">
                <p className="text-xs text-on-surface-variant">
                  Created {when(row.created_at)}
                  {row.created_by && (
                    <>
                      {' '}
                      by <Name of={handleName(row.created_by)} />
                    </>
                  )}
                </p>
                {row.servers.length > 0 && (
                  <p className="text-sm">
                    Joins <Name of={serverCalled(row.servers.join(', '))} />
                  </p>
                )}
                <h4 className="text-sm font-medium">Accounts made with this code</h4>
                {row.uses > 0 && (
                  <Button place="self-start" onClick={() => setMoving(row.id)}>
                    Move these accounts
                  </Button>
                )}
                <Accounts id={row.id} />
              </Stack>
            )}
          </Inset>
        )
      })}
      {moving !== null && (
        <MoveAccounts from={{ from_code: moving }} close={() => setMoving(null)} />
      )}
    </Stack>
  )
}

export function RegistrationCodesSection({ fixedProfile }: { fixedProfile?: AccessProfile } = {}) {
  const [load, source] = useAccountPages(
    (cursor, signal) => ask.call(ops.registration_codes, { query: { cursor }, signal }),
    row => row.id,
    []
  )
  const [profiles] = useAccountSource(
    signal => ask.call(ops.admin_profiles, { query: { archived: 1 }, signal }),
    []
  )
  useRefreshOn(source, { front: true })
  const [editing, setEditing] = useState<RegistrationCode | 'create' | null>(null)
  const [issued, setIssued] = useState<Issued | null>(null)
  const page = useStore(s => s.adminPage)
  useEffect(() => {
    if (!fixedProfile && page?.section === 'registration_codes' && page.row === 'create_code')
      setEditing('create')
  }, [page, fixedProfile])
  const mode = useStore(s => siteDefaults(s).registration)
  const passwords = useStore(s => siteDefaults(s).password_login)
  const openAdmin = useStore(s => s.openAdmin)
  return (
    <Stack gap="sm">
      <Row wrap gap="sm">
        <p className="text-sm text-on-surface-variant min-w-0 flex-1">
          Create registration codes and see which accounts used each one.
        </p>
        <Button onClick={() => source.refresh()}>Refresh</Button>
      </Row>
      {mode !== 'codes' && (
        <Row gap="sm" wrap>
          <span className="text-sm">
            {mode !== 'open'
              ? 'Password sign-up is closed.'
              : passwords
                ? 'Codes are optional for sign-up.'
                : 'Share a sign-up link with a code that allows password sign-in.'}
          </span>
          <Button onClick={() => openAdmin('features', null, 'registration')}>
            Change sign-up
          </Button>
        </Row>
      )}
      <Loaded load={profiles} what="access profiles">
        {all => (
          <>
            <Button
              place="self-start"
              variant="filled"
              icon={Plus}
              disabled={fixedProfile?.archived}
              onClick={() => setEditing('create')}
            >
              New code
            </Button>
            {fixedProfile?.archived && (
              <p className="text-sm">Restore this profile before creating new codes for it.</p>
            )}
            <Loaded load={load} what="registration codes" empty="No registration codes yet.">
              {pages => (
                <>
                  <CodeList
                    rows={pages.items}
                    fixedProfile={fixedProfile}
                    profiles={all}
                    edit={setEditing}
                    refresh={() => source.refresh()}
                  />
                  <More pages={pages} label="Load more codes" />
                </>
              )}
            </Loaded>
            {editing && (
              <CodeEditor
                initialProfile={fixedProfile?.is_default ? null : fixedProfile?.id}
                row={editing === 'create' ? undefined : editing}
                profiles={all}
                close={() => setEditing(null)}
                saved={result => {
                  setEditing(null)
                  setIssued(result ?? null)
                  source.refresh()
                }}
              />
            )}
          </>
        )}
      </Loaded>
      {issued && <RegistrationCodeReveal issued={issued} close={() => setIssued(null)} />}
    </Stack>
  )
}
