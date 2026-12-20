'use client'

import { useState } from 'react'
import { openActionMenu } from '../../../lib/actions/menu'
import type {
  IssuedToken,
  LinkedProvider,
  PersonalToken,
  ReAuthBody,
  TokenLevel,
} from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { useAccount, useStore } from '../../../lib/client/react'
import { scopeDef } from '../../../lib/identity/consent'
import { catalog } from '../../../lib/identity/rules'
import { serverCalled, serverName } from '../../../lib/names'
import {
  chooseScope,
  expiryOf,
  expiryOptions,
  tokenDraft,
  type TokenEdit,
  type TokenPreset,
} from '../../../lib/personal_tokens'
import { sharing } from '../../../lib/platform'
import { time } from '../../../lib/platform/time'
import { Secret, TO_SCREEN } from '../../../lib/secret'
import { errorText } from '../../../lib/slices/ctx'
import { ReAuthPrompt } from '../../backup_phrase/reauth_prompt'
import { Covered } from '../../covered'
import { longPress } from '../../context_menu'
import { Button, CheckRow, RadioRow, Select, TextField } from '../../controls'
import { Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountSource } from '../../loaded'
import { Name } from '../../name'
import { ScopePicker } from '../../oauth/scope_picker'
import { useConfirmation } from '../../sso/use_confirmation'
import { Dialog, FieldError, Masked } from '../../ui'
import { SecurityGroup } from './group'

type Links = Pick<LinkedProvider, 'provider' | 'name'>[]
type Choice =
  | { action: 'create'; preset?: TokenPreset }
  | { action: 'edit' | 'rotate' | 'revoke'; token: PersonalToken }
  | { action: 'all' }
const title = {
  create: 'Create a personal token',
  edit: 'Edit personal token',
  rotate: 'Rotate personal token',
  revoke: 'Revoke personal token',
  all: 'Revoke all personal tokens',
}
const date = (when: number) => new Date(when * 1000).toLocaleString()

function OneTimeSecret({ secret, close }: { secret: Secret<string>; close(): void }) {
  const account = useAccount()
  const current = useConfirmation()
  const [shown, show] = useState(false)
  const [note, setNote] = useState('')
  const copy = async () => {
    if (!current()) return
    const copied = await sharing(account, current).copyText(secret.reveal(TO_SCREEN))
    if (current())
      setNote(copied ? 'Copied' : 'Could not copy. Show the token and copy it by hand.')
  }
  return (
    <Stack gap="md">
      <p>Save this token somewhere safe. You can only see it here once.</p>
      <p>Anyone with the token can use the permissions you selected.</p>
      {shown && (
        <Covered as="code" what="secret" look="select-all break-all">
          {secret.reveal(TO_SCREEN)}
        </Covered>
      )}
      <Row gap="sm" wrap>
        <Button onClick={() => show(!shown)}>{shown ? 'Hide token' : 'Show token'}</Button>
        <Button onClick={() => void copy()}>Copy token</Button>
        <Button variant="filled" onClick={close}>
          Done
        </Button>
      </Row>
      {note && <p role="status">{note}</p>}
    </Stack>
  )
}

function Permissions({ edit, change }: { edit: TokenEdit; change(edit: TokenEdit): void }) {
  const servers = useStore(s => s.me?.servers)
  const { scopes, level } = edit
  const useLevel = (next: TokenLevel) => change({ ...edit, level: next, scopes: catalog()[next] })
  const pick = edit.servers
  return (
    <Stack gap="md">
      <TextField
        label="Token name"
        value={edit.name}
        maxLength={80}
        onChange={e => change({ ...edit, name: e.target.value })}
      />
      <Stack as="fieldset" gap="xs">
        <legend className="text-sm font-medium">Start with a preset</legend>
        <RadioRow
          name="token-level"
          label="Read only"
          line="Only read requests can run, even for permissions with other actions."
          checked={level === 'read'}
          onChange={() => useLevel('read')}
        />
        <RadioRow
          name="token-level"
          label="Read and write"
          line="Allow changes within the permissions below."
          checked={level === 'write'}
          onChange={() => useLevel('write')}
        />
      </Stack>
      <ScopePicker
        available={catalog().write}
        selected={scopes}
        change={(key, on) => change({ ...edit, scopes: chooseScope(scopes, key, on) })}
      />
      <Stack as="fieldset" gap="xs">
        <legend className="text-sm font-medium">Servers</legend>
        <CheckRow
          label="All my servers, including ones I join later"
          checked={pick === null}
          onChange={all => change({ ...edit, servers: all ? null : [] })}
        />
        {pick !== null && (
          <>
            {!pick.length && (
              <p className="text-sm text-on-surface-variant">No server access selected.</p>
            )}
            {servers?.map(server => (
              <CheckRow
                key={server.name}
                label={<Name of={serverName(server)} />}
                checked={pick.includes(server.name)}
                onChange={on =>
                  change({
                    ...edit,
                    servers: on ? [...pick, server.name] : pick.filter(s => s !== server.name),
                  })
                }
              />
            ))}
          </>
        )}
      </Stack>
      <CheckRow
        label="Allow this token to register applications"
        line="Registration is separate from the permissions above."
        checked={edit.register_apps}
        onChange={register_apps => change({ ...edit, register_apps })}
      />
    </Stack>
  )
}

function TokenDialog({
  choice,
  links,
  refresh,
  close,
}: {
  choice: Choice
  links: Links
  refresh(): void
  close(): void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const never = useStore(s => s.settings.personal_tokens_never_expire === true)
  const [edit, setEdit] = useState(() =>
    tokenDraft(
      choice.action === 'edit' ? choice.token : null,
      choice.action === 'create' ? choice.preset : undefined
    )
  )
  const [expiry, setExpiry] = useState('30')
  const [at, setAt] = useState('')
  const [secret, setSecret] = useState<Secret<string> | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [warn, setWarn] = useState(false)
  const editor = choice.action === 'create' || choice.action === 'edit'
  const confirm = async (reauth: ReAuthBody) => {
    if (!current() || busy) return
    const expires = expiryOf(expiry, at, never, time().now())
    if (editor && !edit.name.trim()) throw new Error('Choose a name for this token.')
    if (editor && !edit.scopes.length) throw new Error('Choose at least one permission.')
    if (choice.action === 'create' && !expires) throw new Error('Choose an expiry in the future.')
    setBusy(true)
    try {
      let issued: IssuedToken | undefined
      if (choice.action === 'create') {
        issued = await sendTo(
          account,
          ask.call(ops.create_token, { body: { ...edit, ...expires, reauth } })
        )
      } else if (choice.action === 'edit') {
        await sendTo(
          account,
          ask.call(ops.patch_token, {
            path: { id: choice.token.id },
            body: { ...edit, all_servers: edit.servers === null, reauth },
          })
        )
      } else if (choice.action === 'rotate') {
        issued = await sendTo(
          account,
          ask.call(ops.rotate_token, { path: { id: choice.token.id }, body: { reauth } })
        )
      } else return
      if (!current()) return
      refresh()
      if (issued) setSecret(Secret.of(issued.secret))
      else close()
    } finally {
      if (current()) setBusy(false)
    }
  }
  const revoke = async () => {
    if (!current() || busy) return
    setBusy(true)
    setError(null)
    try {
      if (choice.action === 'all') await sendTo(account, ask.call(ops.revoke_tokens, {}))
      else if (choice.action === 'revoke')
        await sendTo(account, ask.call(ops.revoke_token, { path: { id: choice.token.id } }))
      if (current()) {
        refresh()
        close()
      }
    } catch (e) {
      if (current()) setError(errorText(e))
    } finally {
      if (current()) setBusy(false)
    }
  }
  return (
    <Dialog
      layer="confirm"
      title={secret ? 'Save your personal token' : title[choice.action]}
      onClose={() => {
        if (secret) setWarn(true)
        else if (!busy) close()
      }}
    >
      <Stack gap="md">
        {secret ? (
          <>
            {warn && <p role="alert">Save the token, then select Done.</p>}
            <OneTimeSecret secret={secret} close={close} />
          </>
        ) : (
          <>
            {editor && (
              <Stack as="fieldset" disabled={busy} gap="md">
                <Permissions edit={edit} change={setEdit} />
                {choice.action === 'create' && (
                  <>
                    <Select
                      label="Expires after"
                      value={expiry}
                      onChange={e => setExpiry(e.target.value)}
                    >
                      {expiryOptions
                        .filter(([v]) => v !== 'never' || never)
                        .map(([v, l]) => (
                          <option key={v} value={v}>
                            {l}
                          </option>
                        ))}
                    </Select>
                    {expiry === 'date' && (
                      <TextField
                        label="Expiry in your local time"
                        type="datetime-local"
                        value={at}
                        onChange={e => setAt(e.target.value)}
                      />
                    )}
                  </>
                )}
              </Stack>
            )}
            {choice.action === 'rotate' && (
              <p>
                Replace <Masked text={choice.token.name} /> with a new token. The current token will
                stop working immediately.
              </p>
            )}
            {choice.action === 'revoke' || choice.action === 'all' ? (
              <>
                <p>
                  {choice.action === 'all' ? (
                    'All of your personal tokens will stop working immediately.'
                  ) : (
                    <>
                      <Masked text={choice.token.name} /> will stop working immediately.
                    </>
                  )}
                </p>
                {error && <FieldError message={error} />}
                <Row wrap gap="sm">
                  <Button disabled={busy} onClick={close}>
                    Cancel
                  </Button>
                  <Button variant="filled-danger" disabled={busy} onClick={() => void revoke()}>
                    {choice.action === 'all' ? 'Revoke all' : 'Revoke'}
                  </Button>
                </Row>
              </>
            ) : (
              <ReAuthPrompt purpose="personal_token" links={links} onBody={confirm} />
            )}
          </>
        )}
      </Stack>
    </Dialog>
  )
}

export function TokenSummary({ token }: { token: PersonalToken }) {
  return (
    <Stack gap="xs">
      <strong className="break-words">
        <Masked text={token.name} />
      </strong>
      <p className="text-sm">
        {token.level === 'read' ? 'Read only' : 'Read and write'} ·{' '}
        {token.expires_at === null ? 'Never expires' : 'Expires ' + date(token.expires_at)}
      </p>
      <p className="text-sm text-on-surface-variant">
        Created {date(token.created_at)} ·{' '}
        {token.last_used_at ? 'Last used ' + date(token.last_used_at) : 'Never used'}
        {token.last_location && <Covered what="place"> · {token.last_location}</Covered>}
        {token.last_address && <Covered what="address"> · {token.last_address}</Covered>}
      </p>
      {token.trust_until !== null && (
        <p className="text-sm text-on-surface-variant">
          Proof of work used this period: {token.trust_used ?? 0}. Resets {date(token.trust_until)}.
        </p>
      )}
      <details>
        <summary className="cursor-pointer text-sm font-medium text-primary">
          Permissions and servers
        </summary>
        <Stack gap="xs" as="ul">
          {token.scopes.map(scope => (
            <li key={scope}>{scopeDef(scope)?.line ?? scope}</li>
          ))}
          {token.register_apps && <li>Register applications</li>}
          {token.servers === null ? (
            <li>All servers</li>
          ) : !token.servers.length ? (
            <li>No servers</li>
          ) : (
            token.servers.map(server => (
              <li key={server}>
                <Name of={serverCalled(server)} />
              </li>
            ))
          )}
        </Stack>
      </details>
    </Stack>
  )
}

export function PersonalTokens({ links }: { links: Links }) {
  const account = useAccount()
  const current = useConfirmation()
  const enabled = useStore(s => s.settings.personal_tokens === true)
  const dialog = useStore(s => s.activeDialog)
  const [choice, select] = useState<Choice | null>(() =>
    enabled && dialog?.kind === 'settings' && dialog.focus === 'create_token'
      ? { action: 'create', preset: dialog.tokenPreset }
      : null
  )
  const [load, source] = useAccountSource(() => ask.call(ops.list_tokens, {}), [])
  return (
    <SecurityGroup title="Personal tokens">
      <p className="text-sm text-on-surface-variant">
        {enabled
          ? 'Give a script access to the parts of your account you choose.'
          : 'Personal tokens are off on this site. You can still revoke existing tokens.'}
      </p>
      <Loaded load={load} what="personal tokens">
        {tokens => (
          <>
            <Row gap="sm" wrap>
              {enabled && (
                <Button onClick={() => select({ action: 'create' })}>Create a token</Button>
              )}
              {tokens.length > 0 && (
                <Button onClick={() => select({ action: 'all' })}>Revoke all</Button>
              )}
            </Row>
            {!tokens.length ? (
              <p className="text-sm text-on-surface-variant">No personal tokens.</p>
            ) : (
              <Stack as="ul" gap="sm">
                {tokens.map(token => (
                  <Surface
                    as="li"
                    key={token.id}
                    tone="low"
                    pad="md"
                    radius="lg"
                    gap="sm"
                    {...longPress((x, y) => {
                      if (current())
                        openActionMenu(
                          x,
                          y,
                          {
                            kind: 'personal_token',
                            now: current,
                            select: action =>
                              select(action === 'all' ? { action } : { action, token }),
                          },
                          undefined,
                          account
                        )
                    })}
                  >
                    <TokenSummary token={token} />
                    <Row gap="sm" wrap>
                      {enabled && (
                        <>
                          <Button onClick={() => select({ action: 'edit', token })}>Edit</Button>
                          <Button onClick={() => select({ action: 'rotate', token })}>
                            Rotate
                          </Button>
                        </>
                      )}
                      <Button onClick={() => select({ action: 'revoke', token })}>Revoke</Button>
                    </Row>
                  </Surface>
                ))}
              </Stack>
            )}
          </>
        )}
      </Loaded>
      {choice && (
        <TokenDialog
          choice={choice}
          links={links}
          refresh={() => source.refresh()}
          close={() => select(null)}
        />
      )}
    </SecurityGroup>
  )
}
