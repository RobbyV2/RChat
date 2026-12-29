'use client'

import { useState } from 'react'
import { apiOriginOf, ask, ops, sendTo } from '../../../lib/asks'
import { useAccount, useStore } from '../../../lib/client/react'
import { ADMIN_NOTE, scopeDef } from '../../../lib/identity/consent'
import { catalog } from '../../../lib/identity/rules'
import { offersEncryptedAccess } from '../../../lib/identity/encrypted_access'
import { linkTemplate } from '../../../lib/identity/link_template'
import { serviceHost } from '../../../lib/identity/metadata'
import { Button, CheckRow, Select, TextArea, TextField } from '../../controls'
import { Covered } from '../../covered'
import { Grid, Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountSource, useRefreshWhen } from '../../loaded'
import { CopyValue } from './credentials'
import type { Editor } from './editor'
import { TrySignIn } from './try_sign_in'

function AdminRequest({ editor }: { editor: Editor }) {
  const id = editor.detail.application.id
  const account = useAccount()
  const [load, source] = useAccountSource(
    () => ask.call(ops.application_admin_request, { path: { id } }),
    [id]
  )
  useRefreshWhen(source, editor.revision)
  return (
    <Loaded load={load} what="the site’s decision">
      {request => (
        <Surface tone="low" radius="lg" pad="md" gap="sm">
          <strong>Site administration</strong>
          <p className="text-sm">
            {ADMIN_NOTE} Approval allows this application to ask for the permission.
          </p>
          <p>Request status · {request.status}</p>
          {!['pending', 'approved'].includes(request.status) && (
            <Button
              place="self-start"
              onClick={() =>
                editor.apply(async () => {
                  await sendTo(account, ask.call(ops.request_application_admin, { path: { id } }))
                })
              }
            >
              Request review
            </Button>
          )}
        </Surface>
      )}
    </Loaded>
  )
}

function Permissions({ editor }: { editor: Editor }) {
  const account = useAccount()
  const { settings, application } = editor.detail
  const scopes = settings.scopes ?? []
  const encrypted = useStore(s => offersEncryptedAccess(s.settings, settings))
  const available = catalog().scopes.filter(({ scope }) => {
    if (scopes.includes(scope)) return false
    if (scope === 'encrypted.send') return encrypted && scopes.includes('encrypted.read')
    return scope === 'encrypted.read' ? encrypted : true
  })
  const [scope, choose] = useState('')
  const [optional, pick] = useState(true)
  const chosen = available.find(d => d.scope === scope)
  return (
    <Stack gap="sm">
      <h3 className="font-medium">Permissions</h3>
      {scopes.map(scope => {
        const definition = scopeDef(scope)
        const editable = editor.owner && !definition?.required
        const canRemove = scope !== 'encrypted.read' || !scopes.includes('encrypted.send')
        const canChange = encrypted || !scope.startsWith('encrypted.')
        const isOptional = settings.optional_scopes?.includes(scope) ?? false
        return (
          <Row key={scope} gap="sm" wrap>
            <Stack gap="2xs" place="grow basis-40" look="wrap-anywhere">
              <span className="text-sm">{definition?.line ?? scope}</span>
              <span className="text-xs text-on-surface-variant">
                {scope} · {isOptional ? 'Optional' : 'Required'}
              </span>
            </Stack>
            <Row gap="xs" wrap look="empty:hidden">
              {editable && canChange && (
                <Button
                  onClick={() => editor.edit({ change: 'add_scope', scope, optional: !isOptional })}
                >
                  {isOptional ? 'Make required' : 'Make optional'}
                </Button>
              )}
              {editable && canRemove && (
                <Button
                  variant="danger"
                  onClick={() =>
                    editor.confirm(
                      'Remove permission',
                      'All current connections lose this permission immediately.',
                      () =>
                        sendTo(
                          account,
                          ask.call(ops.edit_application, {
                            path: { id: application.id },
                            body: { change: 'remove_scope', scope },
                          })
                        )
                    )
                  }
                >
                  Remove
                </Button>
              )}
            </Row>
          </Row>
        )
      })}
      {editor.owner && available.length > 0 && (
        <>
          <Select label="Add a permission" value={scope} onChange={e => choose(e.target.value)}>
            <option value="">Choose a permission</option>
            {available.map(d => (
              <option key={d.scope} value={d.scope}>
                {d.line}
              </option>
            ))}
          </Select>
          {chosen && (
            <>
              {chosen.scope.startsWith('encrypted.') && (
                <p className="text-sm text-on-surface-variant">
                  Push the authorization request with the application’s device keys. Each person
                  chooses the encrypted chats to share on an approved device.
                </p>
              )}
              <CheckRow label="Optional" checked={optional} onChange={pick} />
              <Button
                place="self-start"
                onClick={() => editor.edit({ change: 'add_scope', scope, optional })}
              >
                {editor.saveLabel} permission
              </Button>
            </>
          )}
        </>
      )}
      {editor.owner && <AdminRequest editor={editor} />}
    </Stack>
  )
}

export function SignIn({ editor }: { editor: Editor }) {
  const { settings, application, subject_group } = editor.detail
  const account = useAccount()
  const { edit, owner, saveLabel } = editor
  const [address, setAddress] = useState('')
  const [clientType, setClientType] = useState(settings.client_type ?? 'confidential')
  const [grants, setGrants] = useState(settings.grant_types ?? [])
  const [par, setPar] = useState(!!settings.require_par)
  const [alg, setAlg] = useState(settings.id_token_alg ?? 'RS256')
  const [start, setStart] = useState(settings.initiate_login_uri ?? '')
  const [logout, setLogout] = useState((settings.post_logout_uris ?? []).join('\n'))
  const [backchannel, setBackchannel] = useState(settings.backchannel_uri ?? '')
  const [session, setSession] = useState(!!settings.backchannel_session)
  const [group, setGroup] = useState(subject_group)
  const external = !!serviceHost(application.id)
  return (
    <Stack gap="md" look="@container wrap-anywhere">
      {external && <p>This service publishes its own sign-in details.</p>}
      {!owner && !external && (
        <p className="text-sm text-on-surface-variant">Only owners can change sign-in settings.</p>
      )}
      <Stack gap="sm">
        <h3 className="font-medium">Sign-in redirect addresses</h3>
        {settings.redirect_uris?.map(uri => (
          <Row gap="sm" key={uri} wrap>
            <Covered what="address" place="min-w-0 grow basis-40" look="wrap-anywhere">
              {uri}
            </Covered>
            {owner && !external && (
              <Button
                variant="danger"
                onClick={() =>
                  editor.confirm(
                    'Remove redirect address',
                    'This stops new sign-ins at this address immediately.',
                    () =>
                      sendTo(
                        account,
                        ask.call(ops.edit_application, {
                          path: { id: application.id },
                          body: { change: 'remove_redirect', uri },
                        })
                      )
                  )
                }
              >
                Remove
              </Button>
            )}
          </Row>
        ))}
        {owner && !external && (
          <>
            <TextField
              label="New redirect address"
              value={address}
              onChange={e => setAddress(e.target.value)}
            />
            <Button
              place="self-start"
              disabled={!address.trim()}
              onClick={() => edit({ change: 'add_redirect', uri: address.trim() })}
            >
              {saveLabel} redirect address
            </Button>
          </>
        )}
      </Stack>
      <Stack as="fieldset" disabled={!owner || external} gap="md">
        <Stack gap="sm">
          <Select
            label="Client type"
            value={clientType}
            onChange={e => setClientType(e.target.value)}
          >
            <option value="confidential">Confidential</option>
            <option value="public">Public</option>
          </Select>
          <Grid cols={1} gap="xs" lineGap="none" look="@md:grid-cols-2">
            {['authorization_code', 'refresh_token', 'device_code'].map(key => (
              <CheckRow
                key={key}
                label={key.replaceAll('_', ' ')}
                checked={grants.includes(key)}
                onChange={on => setGrants(on ? [...grants, key] : grants.filter(x => x !== key))}
              />
            ))}
            <CheckRow
              label="Require pushed authorization requests (PAR)"
              checked={par}
              onChange={setPar}
            />
          </Grid>
          <Select
            label="ID token signing algorithm"
            value={alg}
            onChange={e => setAlg(e.target.value)}
          >
            <option>RS256</option>
            <option>ES256</option>
          </Select>
          <Button
            place="self-start"
            disabled={!grants.length}
            onClick={() =>
              edit({
                change: 'sign_in',
                client_type: clientType,
                grant_types: grants,
                require_par: par,
                id_token_alg: alg,
              })
            }
          >
            {saveLabel} sign-in settings
          </Button>
        </Stack>
        <Stack gap="sm">
          <TextField
            label="Address where the service starts sign-in"
            value={start}
            onChange={e => setStart(e.target.value)}
          />
          <Button
            place="self-start"
            onClick={() => edit({ change: 'login_uri', initiate_login_uri: start.trim() || null })}
          >
            {saveLabel} start address
          </Button>
        </Stack>
        <Stack gap="sm">
          <TextArea
            label="Return addresses after sign-out, one per line"
            rows={3}
            value={logout}
            onChange={e => setLogout(e.target.value)}
          />
          <TextField
            label="Back-channel sign-out address"
            value={backchannel}
            onChange={e => setBackchannel(e.target.value)}
          />
          <CheckRow
            label="Include the session ID when signing out"
            checked={session}
            onChange={setSession}
          />
          <Button
            place="self-start"
            onClick={() =>
              edit({
                change: 'logout',
                post_logout_uris: logout
                  .split('\n')
                  .map(s => s.trim())
                  .filter(Boolean),
                backchannel_uri: backchannel.trim() || null,
                backchannel_session: session,
              })
            }
          >
            {saveLabel} sign-out settings
          </Button>
        </Stack>
        <Stack gap="sm">
          <TextField
            label="Subject group application ID"
            value={group}
            onChange={e => setGroup(e.target.value)}
          />
          <p className="text-sm">
            Applications in this group receive the same identifier for each account. Enter this
            client’s own ID to separate it.
          </p>
          <Button
            place="self-start"
            disabled={!group.trim() || group === subject_group}
            onClick={() => edit({ change: 'subject_group', application: group.trim() })}
          >
            {saveLabel} subject group
          </Button>
        </Stack>
      </Stack>
      <Permissions editor={editor} />
    </Stack>
  )
}

export function SignInLink({ editor }: { editor: Editor }) {
  const account = useAccount()
  const servers = useStore(s => s.me?.servers ?? [])
  const { settings, application } = editor.detail
  const redirects = settings.redirect_uris ?? []
  const [redirect, select] = useState(redirects[0])
  const [choices, choose] = useState(settings.scopes ?? [])
  const [joins, join] = useState<string[]>([])
  if (application.role === 'viewer') return null
  if (!redirects.length) return <p>Add a redirect address under Sign-in to build a link.</p>
  if (settings.require_par)
    return (
      <Stack gap="sm">
        <p>
          This application requires pushed authorization requests. Send the request to the PAR
          endpoint before redirecting.
        </p>
        <TrySignIn detail={editor.detail} />
      </Stack>
    )
  const selected = redirects.includes(redirect) ? redirect : redirects[0]
  const scopes = (settings.scopes ?? []).filter(s => choices.includes(s))
  const { template, share } = linkTemplate({
    issuer: apiOriginOf(account),
    clientId: application.id,
    redirect: selected,
    scopes,
    joinServers: scopes.includes('servers.join') ? joins : [],
    initiateLoginUri: settings.initiate_login_uri ?? null,
  })
  return (
    <Stack gap="md" look="@container wrap-anywhere">
      <Select label="Return to" value={selected} onChange={e => select(e.target.value)}>
        {redirects.map(uri => (
          <option key={uri}>{uri}</option>
        ))}
      </Select>
      <Grid cols={1} gap="sm" lineGap="none" look="@lg:grid-cols-2">
        {(settings.scopes ?? []).map(scope => (
          <CheckRow
            key={scope}
            checked={choices.includes(scope)}
            disabled={['openid', 'profile'].includes(scope)}
            label={scopeDef(scope)?.line ?? scope}
            onChange={on => choose(on ? [...choices, scope] : choices.filter(s => s !== scope))}
          />
        ))}
      </Grid>
      {scopes.includes('servers.join') && (
        <Stack gap="xs">
          <h3 className="font-medium">Suggest up to five servers</h3>
          <Grid cols={1} gap="sm" lineGap="none" look="@lg:grid-cols-2">
            {servers.map(s => (
              <CheckRow
                key={s.name}
                checked={joins.includes(s.name)}
                disabled={!joins.includes(s.name) && joins.length >= 5}
                label={<Covered what="place">{s.display_name}</Covered>}
                onChange={on => join(on ? [...joins, s.name] : joins.filter(x => x !== s.name))}
              />
            ))}
          </Grid>
        </Stack>
      )}
      <p className="text-sm">
        For each sign-in, replace both placeholders with fresh state and the S256 challenge. Share
        only the service’s sign-in address.
      </p>
      <CopyValue text={template} label="Authorization template" />
      <CopyValue
        text={`const url = new URL(${JSON.stringify(template)})
url.searchParams.set("state", state)
url.searchParams.set("code_challenge", challenge)
location.assign(url)`}
        label="JavaScript example"
      />
      <TrySignIn
        detail={editor.detail}
        scopes={scopes}
        joins={scopes.includes('servers.join') ? joins : []}
      />
      {share && <CopyValue text={share} label="Service sign-in address" />}
    </Stack>
  )
}
