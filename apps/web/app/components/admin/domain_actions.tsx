'use client'

import { useState } from 'react'
import { Plus } from 'lucide-react'
import {
  applyDomainChange,
  canVerify,
  domainContext,
  domainLock,
  domainProposal,
  usingDomain,
  type Domain,
  type DomainCap,
  type DomainProposal,
  type DomainResult,
} from '../../lib/admin/domain_actions'
import { useAccount, useStore } from '../../lib/client/react'
import { instanceAddress, instanceName } from '../../lib/names'
import type { ReAuthBody } from '../../lib/types'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Button, CheckRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Name, NameInput, NameSelect } from '../name'
import { Covered } from '../covered'
import { Loaded, useAccountSource } from '../loaded'
import { ask, ops } from '../../lib/asks'
import { SignInLinks } from '../sso/sign_in_methods'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, DialogActions, FieldError } from '../ui'

const titles = {
  add: 'Add pending domain',
  edit: 'Change domain details',
  disable: 'Disable domain',
  check: 'Verify active domain',
}

type Completion = {
  close: () => void
  saved: (result: DomainResult) => void
  refresh?: () => void
}

export function DomainReview({ change }: { change: DomainProposal }) {
  const account = useAccount()
  const host = change.kind === 'add' ? change.fields.host : change.domain.host
  return (
    <Surface pad="md" gap="sm" radius="lg" tone={change.kind === 'disable' ? 'error' : 'base'}>
      <Name as="h3" of={instanceAddress(host)} look="font-medium wrap-anywhere" />
      {change.kind === 'disable' ? (
        <>
          <p>
            {change.domain.sessions === 1
              ? 'This address currently has 1 session.'
              : 'This address currently has ' + change.domain.sessions + ' sessions.'}{' '}
            Disabling it signs out all sessions issued on this address, including any that start
            before the change takes effect. Accounts and messages stay on the site.
          </p>
          {usingDomain(account, change.domain) && (
            <p>This app uses that address. You will be signed out here too.</p>
          )}
        </>
      ) : change.kind === 'check' ? (
        <>
          <p>
            The server checks public DNS and sends an HTTPS challenge to this address only if every
            answer matches one of the primary domain’s addresses.
          </p>
          <p>
            Starting the check clears the previous proof. Sign-in handoffs require both addresses of
            a configured pair to pass within the last two hours and the person to consent.
          </p>
        </>
      ) : (
        <>
          {change.kind === 'add' && (
            <p>This adds a pending address. Only the server configuration can activate it.</p>
          )}
          {change.fields.label !== undefined && (
            <p className="wrap-anywhere">
              {change.fields.label ? (
                <>
                  Admin label · <Name of={instanceName(change.fields.label)} />
                </>
              ) : (
                'Remove the admin label.'
              )}
            </p>
          )}
          {change.kind === 'edit' && change.fields.cap_profile !== undefined && (
            <p className="wrap-anywhere">
              {change.fields.cap_profile === null ? (
                'Remove the extra access limit for this domain.'
              ) : (
                <>
                  Limit sessions on this domain to <Covered what="value">{change.capName}</Covered>{' '}
                  (profile #{change.fields.cap_profile}).
                </>
              )}
            </p>
          )}
          {change.fields.listed !== undefined && (
            <p>
              {change.fields.listed
                ? 'List this address in public discovery when active.'
                : 'Keep this address out of public discovery.'}
            </p>
          )}
        </>
      )}
    </Surface>
  )
}

// Keep the reviewed values fixed for the entire identity prompt, including
// time spent in a sign-in provider's popup.
function ConfirmDomain({ change, close, saved, refresh }: Completion & { change: DomainProposal }) {
  const account = useAccount()
  const current = useConfirmation()
  const [busy, setBusy] = useState(false)
  const [agreed, agree] = useState(false)
  const prompt =
    change.kind === 'disable'
      ? 'Disable this address and sign out its sessions'
      : change.kind === 'check'
        ? 'Send the verification request to this address'
        : null
  const confirm = async (proof: ReAuthBody) => {
    if (busy || !current() || (prompt && !agreed)) return
    setBusy(true)
    try {
      const result = await applyDomainChange(account, change, proof, current)
      if (current() && result) saved(result)
    } catch (e) {
      // Failed checks can clear an earlier proof. A lock or count can also
      // change while the dialog is open.
      if (current()) refresh?.()
      throw e
    } finally {
      if (current()) setBusy(false)
    }
  }
  return (
    <Dialog
      title={titles[change.kind]}
      layer="confirm"
      onClose={() => {
        if (!busy) close()
      }}
    >
      <Stack gap="md">
        <DomainReview change={change} />
        {prompt && <CheckRow checked={agreed} label={prompt} disabled={busy} onChange={agree} />}
        {(!prompt || agreed) && (
          <SignInLinks>
            {(links, list) => (
              <>
                {list.notice}
                <p className="text-sm">Confirming your identity applies this change.</p>
                <ReAuthPrompt
                  purpose="domains"
                  context={domainContext(change)}
                  links={links ?? []}
                  onBody={confirm}
                />
              </>
            )}
          </SignInLinks>
        )}
        <Button place="self-end" onClick={close} disabled={busy}>
          Cancel
        </Button>
      </Stack>
    </Dialog>
  )
}

function DomainCapField({
  value,
  choose,
}: {
  value: DomainCap
  choose: (next: DomainCap) => void
}) {
  const [load] = useAccountSource(signal => ask.call(ops.admin_profiles, { signal }), [])
  return (
    <Loaded load={load} what="domain profile caps">
      {profiles => (
        <Stack gap="xs">
          <Stack as="label" gap="xs" text="sm">
            Limit sessions on this address
            <NameSelect
              value={value?.id ?? ''}
              onChange={event => {
                if (!event.target.value) return choose(null)
                const profile = profiles.find(
                  p => p.id === Number(event.target.value) && !p.archived && !p.is_default
                )
                if (profile) choose({ id: profile.id, name: profile.name })
              }}
            >
              <option value="">No additional limit</option>
              {value && !profiles.some(profile => profile.id === value.id) && (
                <option value={value.id} disabled>
                  Current profile unavailable
                </option>
              )}
              {profiles
                .filter(
                  profile => !profile.is_default && (!profile.archived || profile.id === value?.id)
                )
                .map(profile => (
                  <option key={profile.id} value={profile.id} disabled={profile.archived}>
                    {profile.name}
                  </option>
                ))}
            </NameSelect>
          </Stack>
          <p className="text-sm text-on-surface-variant">
            Accounts keep their existing profiles. The selected profile can only restrict what they
            do on this address.
          </p>
        </Stack>
      )}
    </Loaded>
  )
}

function DomainEditor({ domain: initial, ...events }: Completion & { domain: Domain | null }) {
  // Keep the original baseline if the inventory refreshes during an edit.
  const [domain] = useState(initial)
  const [host, setHost] = useState('')
  const [label, setLabel] = useState(domain?.label ?? '')
  const [listed, setListed] = useState(domain?.listed ?? false)
  const [cap, setCap] = useState<DomainCap>(
    domain?.cap_profile_id ? { id: domain.cap_profile_id, name: domain.cap_profile ?? '' } : null
  )
  const [review, setReview] = useState<DomainProposal | null>(null)
  const proposal = domainProposal(domain, host, label, listed, cap)
  const invalid = typeof proposal === 'string'
  const changed = domain
    ? label !== (domain.label ?? '') ||
      listed !== domain.listed ||
      (cap?.id ?? null) !== (domain.cap_profile_id ?? null)
    : !!host
  if (review) return <ConfirmDomain {...events} change={review} />
  return (
    <Dialog title={domain ? 'Edit domain' : 'Add a domain'} onClose={events.close}>
      <Stack
        as="form"
        gap="md"
        onSubmit={e => {
          e.preventDefault()
          if (!invalid) setReview(proposal)
        }}
      >
        {domain ? (
          <Name of={instanceAddress(domain.host)} look="font-medium wrap-anywhere" />
        ) : (
          <>
            <Stack as="label" gap="xs" text="sm">
              DNS name and optional port
              <NameInput
                required
                autoComplete="off"
                autoCapitalize="none"
                spellCheck={false}
                placeholder="chat.example.org"
                value={host}
                onChange={e => setHost(e.target.value)}
              />
            </Stack>
            <p className="text-sm">
              New domains stay pending. Configure DNS and HTTPS, then activate the address through
              the server configuration.
            </p>
          </>
        )}
        <Stack as="label" gap="xs" text="sm">
          Admin label (optional)
          <NameInput value={label} autoComplete="off" onChange={e => setLabel(e.target.value)} />
        </Stack>
        {domain && <DomainCapField value={cap} choose={setCap} />}
        <CheckRow
          label="List in public discovery when active"
          checked={listed}
          onChange={setListed}
        />
        <FieldError message={invalid && changed ? proposal : null} />
        <DialogActions onCancel={events.close}>
          <Button type="submit" variant="filled" disabled={invalid}>
            Review change
          </Button>
        </DialogActions>
      </Stack>
    </Dialog>
  )
}

export function AddDomain({ onAdded }: { onAdded: (id: number) => void }) {
  const admin = useStore(s => !!s.token && !s.guest && !!s.me?.is_site_admin)
  const [open, setOpen] = useState(false)
  if (!admin) return null
  return (
    <>
      <Button icon={Plus} variant="filled" onClick={() => setOpen(true)}>
        Add domain
      </Button>
      {open && (
        <DomainEditor
          domain={null}
          close={() => setOpen(false)}
          saved={result => {
            setOpen(false)
            onAdded(result.id)
          }}
        />
      )}
    </>
  )
}

export function DomainActions({ domain, refresh }: { domain: Domain; refresh: () => void }) {
  const admin = useStore(s => !!s.token && !s.guest && !!s.me?.is_site_admin)
  const [dialog, setDialog] = useState<'edit' | DomainProposal | null>(null)
  const [notice, setNotice] = useState('')
  if (!admin) return null
  const lock = domainLock(domain)
  const verify = canVerify(domain)
  function start(action: 'edit' | 'check' | 'disable') {
    setNotice('')
    setDialog(action === 'edit' ? 'edit' : { kind: action, domain })
  }
  const close = () => setDialog(null)
  function saved(result: DomainResult) {
    close()
    if ('verified_at' in result) {
      const expires = Math.min(result.verified_at, result.addresses_at) + 7200
      setNotice(
        'Verification succeeded. Recheck by ' + new Date(expires * 1000).toLocaleString() + '.'
      )
    } else if (result.state === 'disabled') {
      setNotice(
        'Domain disabled. Signed out ' +
          result.signed_out +
          (result.signed_out === 1 ? ' session.' : ' sessions.')
      )
    } else setNotice('Domain details saved.')
    refresh()
  }
  return (
    <Stack gap="sm">
      {notice && (
        <p role="status" className="text-sm">
          {notice}
        </p>
      )}
      {lock && <p className="text-sm">{lock}</p>}
      {domain.state === 'pending' && (
        <p className="text-sm">
          Pending addresses cannot be verified here. Activate this address in the server
          configuration first.
        </p>
      )}
      {verify && (
        <p className="text-sm">
          For sign-in handoffs, verify both addresses of a configured pair every two hours.
          Verification contacts this address only after you confirm.
        </p>
      )}
      <Row wrap gap="sm">
        {!lock && <Button onClick={() => start('edit')}>Edit domain</Button>}
        {verify && <Button onClick={() => start('check')}>Verify domain</Button>}
        {!lock && (
          <Button variant="danger" onClick={() => start('disable')}>
            Disable domain
          </Button>
        )}
      </Row>
      {dialog === 'edit' && !lock && (
        <DomainEditor domain={domain} close={close} refresh={refresh} saved={saved} />
      )}
      {dialog && dialog !== 'edit' && (dialog.kind === 'check' ? verify : !lock) && (
        <ConfirmDomain change={dialog} close={close} refresh={refresh} saved={saved} />
      )}
    </Stack>
  )
}
