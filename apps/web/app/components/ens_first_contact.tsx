'use client'

import { lazy, Suspense, useEffect, useRef, useState } from 'react'
import { useStore } from '../lib/client/react'
import { fieldLabelLook } from '../lib/controls'
import { checkEnsContact, ENS_CARD, ensName, type EnsContact } from '../lib/ens_contact'
import { Button } from './controls'
import { Covered } from './covered'
import { Stack } from './layout'
import { NameInput } from './name'
import { FieldError } from './ui'

const OperatorLookup = lazy(() =>
  import('./admin/ens_lookup').then(module => ({ default: module.EnsLookup }))
)

// Mounted with the address as its key. Editing the name cancels the request
// and discards the review, as does editing either of the fields below.
export function EnsFirstContact({
  address,
  busy,
  onContinue,
}: {
  address: string
  busy: boolean
  onContinue: (contact: EnsContact) => void
}) {
  const [record, setRecord] = useState('')
  const [primary, setPrimary] = useState('')
  const [contact, setContact] = useState<EnsContact | null>(null)
  const [checking, setChecking] = useState(false)
  const operator = useStore(s => !!s.token && !s.guest && !!s.me?.is_site_admin)
  const [error, setError] = useState<string | null>(null)
  const pending = useRef<AbortController | null>(null)
  useEffect(() => () => pending.current?.abort(), [])

  function clear() {
    pending.current?.abort()
    pending.current = null
    setChecking(false)
    setError(null)
    setContact(null)
  }

  async function check() {
    if (busy || pending.current) return
    clear()
    const controller = new AbortController()
    pending.current = controller
    setChecking(true)
    try {
      const result = await checkEnsContact(address, record, primary, controller.signal)
      if (!controller.signal.aborted) setContact(result)
    } catch (e) {
      if (!controller.signal.aborted)
        setError(e instanceof Error ? e.message : 'Could not check the signed card.')
    } finally {
      if (pending.current === controller) {
        pending.current = null
        setChecking(false)
      }
    }
  }

  if (!ensName(address))
    return (
      <FieldError message="Enter a plain ASCII ENS name such as chat.eth. This app cannot check other spellings." />
    )

  return (
    <Stack gap="md">
      <p className="text-sm">
        This device cannot verify ENS names. Check the{' '}
        <code className="wrap-anywhere">{ENS_CARD}</code> text record on another device you trust.
        Enter the site's HTTPS address from a separate trusted source.
      </p>
      {operator && (
        <Suspense fallback={null}>
          <OperatorLookup
            address={address}
            disabled={busy || checking}
            onUse={value => {
              clear()
              setRecord(value)
            }}
          />
        </Suspense>
      )}
      <Stack as="label" gap="2xs">
        <span className={fieldLabelLook}>ENS card record</span>
        <NameInput
          value={record}
          placeholder="ipfs://bafkrei…"
          autoCapitalize="none"
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          disabled={busy}
          onChange={e => {
            clear()
            setRecord(e.target.value)
          }}
        />
      </Stack>
      <Stack as="label" gap="2xs">
        <span className={fieldLabelLook}>Primary HTTPS address</span>
        <NameInput
          value={primary}
          placeholder="https://chat.example.com"
          inputMode="url"
          autoCapitalize="none"
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          disabled={busy}
          onChange={e => {
            clear()
            setPrimary(e.target.value)
          }}
        />
      </Stack>
      <p className="text-sm">
        Checking the signed card contacts only this HTTPS address. The site sees your connection
        address. This request omits the ENS name and your sign-in details.
      </p>
      <Button
        size="md"
        place="self-start"
        busy={checking}
        disabled={busy || !record || !primary}
        onClick={() => void check()}
      >
        Check signed card
      </Button>
      <FieldError message={error} />
      {contact && (
        <>
          <div role="status" className="text-sm wrap-anywhere">
            <p>
              <Covered what="address">{contact.origin}</Covered> returned a valid signed card
              matching the selected record.
            </p>
            <p>
              Signing key ·{' '}
              <Covered what="value" as="code">
                {contact.signer}
              </Covered>
            </p>
            <p>
              ENS name · <Covered what="address">{contact.name}</Covered> · Not checked on this
              device.
            </p>
          </div>
          <Button
            size="md"
            variant="filled"
            place="self-start"
            busy={busy}
            onClick={() => onContinue(contact)}
          >
            Continue with HTTPS
          </Button>
        </>
      )}
    </Stack>
  )
}
