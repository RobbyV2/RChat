'use client'

import { useState } from 'react'
import type { ProxyAccount, ProxyDefinition, ProxySite, ProxySites } from '../../lib/api/gen'
import { ask, asked, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import {
  ACCOUNTS_MAX,
  HOSTS_MAX,
  PRESETS,
  cookieWarning,
  missingEnv,
  snippet,
  validAddress,
  type ProxyKind,
} from '../../lib/identity/proxy_setup'
import { handleName, serverCalled } from '../../lib/names'
import { sharing } from '../../lib/platform'
import { errorText } from '../../lib/slices/ctx'
import { Button, CheckRow, ListRow, Select, TextArea, TextField } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Loaded, useAccountRequest, useAccountSource, useAction } from '../loaded'
import { Name, NameInput } from '../name'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, FieldError, Masked, fieldCls } from '../ui'
import { RoleToggles, ServerSearch } from './accounts'

function Matches({
  q,
  add,
  picked,
}: {
  q: string
  add(value: ProxyAccount): void
  picked: ProxyAccount[]
}) {
  const load = useAccountRequest(
    () => asked(ask.call(ops.admin_list_users, { query: { q, limit: 10 } }), page => page.items),
    [q],
    { delayMs: 300, empty: items => !items.length }
  )
  return (
    <Loaded load={load} skeleton={null} what="matching accounts" empty="No account with that name">
      {items => (
        <Stack gap="2xs">
          {items.map(user => {
            const uid = user.uid
            if (!uid || picked.some(row => row.uid === uid)) return null
            return (
              <ListRow
                key={uid}
                variant="card"
                label={<Name of={handleName(user.username)} />}
                onClick={() => add({ uid, username: user.username })}
              />
            )
          })}
        </Stack>
      )}
    </Loaded>
  )
}

function Accounts({
  picked,
  change,
}: {
  picked: ProxyAccount[]
  change(accounts: ProxyAccount[]): void
}) {
  const [q, setQ] = useState('')
  return (
    <Stack gap="xs">
      <strong>Listed accounts</strong>
      {picked.map(row => (
        <Row key={row.uid} gap="sm" wrap>
          <span className="min-w-0 flex-1 truncate">
            {row.username ? <Name of={handleName(row.username)} /> : 'Deleted account'}
          </span>
          <Button onClick={() => change(picked.filter(item => item.uid !== row.uid))}>
            Remove
          </Button>
        </Row>
      ))}
      {picked.length < ACCOUNTS_MAX && (
        <>
          <NameInput
            value={q}
            onChange={e => setQ(e.target.value)}
            className={fieldCls}
            placeholder="Search by username"
            aria-label="Find an account"
          />
          {q.trim() && (
            <Matches
              q={q.trim()}
              picked={picked}
              add={value => {
                change([...picked, value])
                setQ('')
              }}
            />
          )}
        </>
      )}
    </Stack>
  )
}

function Editor({
  site,
  sites,
  close,
  saved,
}: {
  site?: ProxySite
  sites: ProxySites
  close(): void
  saved(site: ProxySite): void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const { busy, error, run } = useAction()
  const settings = site?.settings
  const [name, setName] = useState(settings?.name ?? '')
  const [hosts, setHosts] = useState(settings?.hosts.join('\n') ?? '')
  const [domain, setDomain] = useState(settings?.cookie_domain ?? '')
  const [preset, setPreset] = useState(settings?.preset ?? 'rchat')
  const [hours, setHours] = useState(String(settings?.session_hours ?? 24))
  const [two, setTwo] = useState(settings?.needs_two_factor ?? false)
  const [paused, setPaused] = useState(settings?.paused ?? false)
  const [everyone, setEveryone] = useState(settings?.everyone ?? true)
  const [server, setServer] = useState<string | null>(settings?.server ?? null)
  const [roles, setRoles] = useState(settings?.roles ?? [])
  const [accounts, setAccounts] = useState(site?.accounts ?? [])
  const save = () =>
    void run(
      async () => {
        if (!current()) return
        const body: ProxyDefinition = {
          name: name.trim(),
          hosts: hosts
            .split('\n')
            .map(h => h.trim())
            .filter(Boolean),
          cookie_domain: domain.trim() || null,
          preset,
          session_hours: Number(hours),
          needs_two_factor: two,
          paused,
          everyone,
          server: everyone ? null : server,
          roles: everyone || !server ? [] : roles,
          accounts: everyone ? [] : accounts.map(a => a.uid),
        }
        const result = site
          ? await sendTo(
              account,
              ask.call(ops.admin_update_proxy_application, {
                path: { id: site.id },
                body: { rev: site.rev, settings: body },
              })
            )
          : await sendTo(account, ask.call(ops.admin_create_proxy_application, { body }))
        if (current()) saved(result)
      },
      { text: errorText }
    )
  return (
    <Dialog
      layer="confirm"
      title={site ? 'Edit proxy application' : 'New proxy application'}
      onClose={() => {
        if (!busy) close()
      }}
    >
      <Stack gap="lg">
        <Stack gap="sm">
          <TextField
            label="Application name"
            value={name}
            maxLength={32}
            onChange={e => setName(e.target.value)}
          />
          <TextArea
            label="Protected hosts, one per line"
            rows={3}
            value={hosts}
            onChange={e => setHosts(e.target.value)}
          />
          <p className="text-sm text-on-surface-variant">
            Choose up to {HOSTS_MAX} hosts from{' '}
            <Covered what="address">{sites.hosts.join(', ')}</Covered>.
          </p>
          <TextField
            label="Shared cookie domain (optional)"
            value={domain}
            onChange={e => setDomain(e.target.value)}
          />
          {domain.trim() && (
            <p role="status">
              <Covered what="address">{cookieWarning(domain.trim())}</Covered>
            </p>
          )}
        </Stack>
        <Stack gap="sm">
          <strong>Who can sign in</strong>
          <CheckRow label="Anyone with an account here" checked={everyone} onChange={setEveryone} />
          {!everyone && (
            <>
              <p className="text-sm">
                Allow members of a server or any listed account. Select roles to limit which members
                qualify.
              </p>
              {server ? (
                <Stack gap="xs">
                  <Row gap="sm" wrap>
                    <Name of={serverCalled(server)} />
                    <Button
                      onClick={() => {
                        setServer(null)
                        setRoles([])
                      }}
                    >
                      Remove server
                    </Button>
                  </Row>
                  <RoleToggles server={server} roles={roles} onChange={setRoles} />
                </Stack>
              ) : (
                <ServerSearch taken={[]} disabled={busy} onPick={s => setServer(s.name)} />
              )}
              <Accounts picked={accounts} change={setAccounts} />
            </>
          )}
          <CheckRow label="Require two-factor authentication" checked={two} onChange={setTwo} />
        </Stack>
        <Stack gap="sm">
          <Select label="Identity headers" value={preset} onChange={e => setPreset(e.target.value)}>
            {PRESETS.map(p => (
              <option key={p.id} value={p.id}>
                {p.label}
              </option>
            ))}
          </Select>
          <TextField
            label="Session length in hours"
            type="number"
            min={1}
            max={720}
            value={hours}
            onChange={e => setHours(e.target.value)}
          />
          <p className="text-sm text-on-surface-variant">
            Sessions also end after 12 hours of inactivity.
          </p>
          {site && (
            <>
              <CheckRow label="Pause access" checked={paused} onChange={setPaused} />
              <p>Saving changes ends this site’s existing sessions.</p>
            </>
          )}
        </Stack>
        <FieldError message={error} />
        <Row gap="sm" wrap justify="end">
          <Button onClick={close} disabled={busy}>
            Cancel
          </Button>
          <Button
            variant="filled"
            disabled={
              busy || !name.trim() || !hosts.trim() || (!everyone && !server && !accounts.length)
            }
            onClick={save}
          >
            {site ? 'Save changes' : 'Create application'}
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

function Instructions({ site }: { site: ProxySite }) {
  const account = useAccount()
  const current = useConfirmation()
  const [host, setHost] = useState(site.settings.hosts[0])
  const [kind, setKind] = useState<ProxyKind>('nginx')
  const [address, setAddress] = useState('rchat:3000')
  const [upstream, setUpstream] = useState('app:8080')
  const [message, setMessage] = useState('')
  const { busy, error, run } = useAction()
  const preset = PRESETS.find(p => p.id === site.settings.preset)?.id ?? 'rchat'
  const text =
    validAddress(address) && validAddress(upstream)
      ? snippet(kind, { host, applicationId: site.id, address, upstream, preset })
      : ''
  const copy = () =>
    void run(
      async () => {
        const ok = await sharing(account, current).copyText(text)
        if (current()) setMessage(ok ? 'Copied' : 'Select the configuration and copy it by hand.')
      },
      { text: errorText }
    )
  const test = () =>
    void run(
      async () => {
        if (!current()) return
        setMessage('')
        await sendTo(account, ask.call(ops.admin_test_proxy_application, { path: { id: site.id } }))
        if (current())
          setMessage(
            'The first host is ready to start sign-in. Check the installed configuration from that site.'
          )
      },
      { text: errorText }
    )
  return (
    <Stack gap="sm">
      <Select
        label="Reverse proxy"
        value={kind}
        onChange={e => {
          setMessage('')
          setKind(e.target.value as ProxyKind)
        }}
      >
        <option value="nginx">nginx</option>
        <option value="traefik">Traefik</option>
        <option value="caddy">Caddy</option>
      </Select>
      {site.settings.hosts.length > 1 && (
        <Select label="Protected host" value={host} onChange={e => setHost(e.target.value)}>
          {site.settings.hosts.map(h => (
            <option key={h}>{h}</option>
          ))}
        </Select>
      )}
      <TextField
        label="Internal sign-in address"
        value={address}
        onChange={e => setAddress(e.target.value)}
      />
      <TextField
        label="Protected service address"
        value={upstream}
        onChange={e => setUpstream(e.target.value)}
      />
      {text ? (
        <Covered as="div" what="address">
          <TextArea label="Configuration" code rows={9} readOnly value={text} />
        </Covered>
      ) : (
        <p>Use a hostname with an optional port for each address.</p>
      )}
      {kind === 'traefik' && (
        <p className="text-sm">
          Only trust the identity headers listed in the configuration. Other headers with similar
          prefixes may pass through.
        </p>
      )}
      <Row gap="sm" wrap>
        <Button disabled={!text || busy} onClick={copy}>
          Copy configuration
        </Button>
        <Button disabled={busy} onClick={test}>
          Test sign-in
        </Button>
      </Row>
      {message && <p role="status">{message}</p>}
      <FieldError message={error} />
    </Stack>
  )
}

function Setup({ sites, id, refresh }: { sites: ProxySites; id?: string; refresh(): void }) {
  const account = useAccount()
  const current = useConfirmation()
  const open = useStore(s => s.openAdmin)
  const [edit, setEdit] = useState(false)
  const [remove, setRemove] = useState(false)
  const { busy, error, run } = useAction()
  const site = sites.applications.find(s => s.id === id)
  const missing = missingEnv({ hosts: sites.hosts.length > 0, peers: sites.has_check_peers })
  const destroy = () =>
    void run(
      async () => {
        if (!site || !current()) return
        await sendTo(
          account,
          ask.call(ops.admin_delete_proxy_application, { path: { id: site.id } })
        )
        if (current()) open('applications')
      },
      { text: errorText }
    )
  if (id && !site) return <p>This proxy application is no longer available.</p>
  return (
    <Surface tone="low" radius="lg" gap="md" pad="md">
      {site ? (
        <Stack gap="sm">
          <h3 className="font-medium">
            <Masked text={site.settings.name} />
            {site.settings.paused && ' · Paused'}
          </h3>
          <Covered what="address" look="break-words">
            {site.settings.hosts.join(', ')}
          </Covered>
          <Row gap="sm" wrap>
            <Button variant="filled" onClick={() => setEdit(true)} disabled={!!missing}>
              Edit proxy application
            </Button>
            <Button variant="danger" onClick={() => setRemove(true)}>
              Delete
            </Button>
          </Row>
          {!missing && <Instructions key={site.rev} site={site} />}
        </Stack>
      ) : (
        <>
          <strong>Proxy applications</strong>
          <p>Use accounts here to sign in to sites behind your reverse proxy.</p>
          {sites.may_create && !missing && (
            <Button place="self-start" variant="filled" onClick={() => setEdit(true)}>
              New proxy application
            </Button>
          )}
        </>
      )}
      {missing && <p className="text-sm text-on-surface-variant">{missing}</p>}
      {edit && (
        <Editor
          site={site}
          sites={sites}
          close={() => setEdit(false)}
          saved={result => {
            setEdit(false)
            if (site) refresh()
            else open('applications', result.id)
          }}
        />
      )}
      {remove && site && (
        <Dialog
          layer="confirm"
          title="Delete proxy application?"
          onClose={() => {
            if (!busy) setRemove(false)
          }}
        >
          <Stack gap="md">
            <p>
              Deleting <Masked text={site.settings.name} /> ends all its sign-ins and releases its
              hosts. Remove the configuration from your reverse proxy too.
            </p>
            <FieldError message={error} />
            <Row gap="sm" justify="end" wrap>
              <Button onClick={() => setRemove(false)} disabled={busy}>
                Cancel
              </Button>
              <Button variant="danger" disabled={busy} onClick={destroy}>
                Delete application
              </Button>
            </Row>
          </Stack>
        </Dialog>
      )}
    </Surface>
  )
}

export function ProxyApps({ id }: { id?: string }) {
  const [load, source] = useAccountSource(() => ask.call(ops.admin_proxy_applications, {}), [])
  return (
    <Loaded load={load} what="proxy applications">
      {sites => <Setup id={id} sites={sites} refresh={() => source.refresh()} />}
    </Loaded>
  )
}
