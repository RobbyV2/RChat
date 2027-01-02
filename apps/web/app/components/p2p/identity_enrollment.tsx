'use client'
import { NameInput, NameSelect } from '../name'

import { Button } from '../controls'
import { ActionGrid, Stack, Surface } from '../layout'
import { DialogActions } from '../ui'
import { useEffect, useRef, useState } from 'react'
import { AccountProvider, useAccount, useLiveSessions } from '../../lib/client/react'
import { client } from '../../lib/client/client'
import type { AccountSession } from '../../lib/client/session'
import {
  creationChoices,
  identityOwner,
  reserveIdentity,
} from '../../lib/client/identity_enrollment'
import { P2pProvider } from '../../lib/client/p2p_react'
import { p2pTrustText } from '../../lib/add_instance'
import { sharing, shellInfo } from '../../lib/platform'
import { FILE_LIMITS, decodeConfig, splitFile } from '../../lib/config_transfer'
import { filesHead, type BackupBinding, type P2pSection } from '../../lib/p2p/transfer'
import type { BackupEntry } from '../../lib/api/gen'
import { downloadBackup } from '../../lib/p2p/backup'
import type { FilesPart } from '../../lib/p2p/app'
import { P2pImport } from './p2p_transfer'
import { PhraseInput } from '../backup_phrase/phrase_input'
import { time } from '../../lib/platform/time'

type Slot = Awaited<ReturnType<typeof reserveIdentity>>
export type ImportedSection = {
  section: P2pSection
  files: FilesPart | null
  backup?: BackupBinding
}

export function IdentityEnrollment({
  account,
  cancel,
  imported,
  restore,
  fixedAccount = false,
  fromPhrase = false,
  pad = 'md',
}: {
  account: AccountSession
  cancel: () => void
  imported?: ImportedSection
  restore?: BackupEntry
  fixedAccount?: boolean
  fromPhrase?: boolean
  pad?: 'none' | 'md'
}) {
  const source = useAccount()
  const sessions = useLiveSessions()
  const [target, setTarget] = useState(account)
  const [trusted, trust] = useState(false)
  const [words, setWords] = useState<string[] | null>(null)
  const [name, setName] = useState('')
  const [named, setNamed] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [pending, setPending] = useState<{ slot: Slot; data: ImportedSection } | null>(null)
  const applying = useRef(false)
  const active = useRef(true)
  const stop = useRef<AbortController | null>(null)
  const reserved = useRef<Slot | null>(null)
  const owner = useRef<ReturnType<typeof identityOwner> | null>(null)
  useEffect(() => {
    active.current = true
    return () => {
      active.current = false
      stop.current?.abort()
      if (!applying.current && reserved.current) void reserved.current.cancel()
    }
  }, [])
  const finish = (slot: Slot) => {
    if (!slot.current() || !active.current) return
    reserved.current = null
    cancel()
    source.store.getState().closeDialog()
    client.show(target)
    target.identities.show(slot.app)
    slot.app.p2p.openHome()
    if (restore || fromPhrase) slot.app.p2pHost.toast('P2P identity restored.')
  }
  const submit = async (file: boolean) => {
    if (busy || !owner.current?.current() || (fromPhrase && (!words || !name.trim()))) return
    setBusy(true)
    setError('')
    let slot: Slot | null = null
    try {
      let data = imported
      if (restore) {
        const ctl = new AbortController()
        stop.current = ctl
        data = await downloadBackup(target, restore, ctl.signal)
      } else if (file && !data) {
        const blob = await sharing().openBlob('.rchat,text/plain,application/octet-stream')
        if (!blob) return
        const split = await splitFile(blob)
        if (!split) throw Error('Could not read the config file')
        const decoded = await decodeConfig(split.text.trim(), time().now(), FILE_LIMITS)
        if (!decoded.ok) throw Error(decoded.error)
        if (!decoded.doc.p2p) throw Error('This file contains no P2P identity')
        const head = await filesHead(split.rest, target.identities.get()?.p2p.limits().transfer)
        data = { section: decoded.doc.p2p, files: head ? { blob: split.rest, head } : null }
      }
      if (!active.current || !owner.current?.current()) return
      slot = await reserveIdentity(
        target,
        restore || (fixedAccount && imported) ? 'P2P identity' : name
      )
      if (!active.current || !slot.current()) {
        await slot.cancel()
        return
      }
      reserved.current = slot
      if (fromPhrase && words) {
        applying.current = true
        const result = await slot.app.p2pTransfer.apply({
          kind: 'phrase',
          name: name.trim(),
          words,
          destinationKey: null,
        })
        if (!result.ok) throw Error(result.error)
        finish(slot)
      } else if (data) setPending({ slot, data })
      else {
        await slot.app.p2p.enable(name.trim())
        if (!slot.app.useP2p.getState().enabled) throw Error('Could not enable this identity')
        finish(slot)
      }
    } catch (e) {
      if (slot) await slot.cancel()
      reserved.current = null
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      applying.current = false
      setBusy(false)
    }
  }
  const choices = creationChoices(['none'], null, null)
  const eligible = sessions.filter(a => {
    const s = a.store.getState()
    return s.me && !s.guest && s.settings.p2p
  })
  const canContinue = !!name.trim() && eligible.includes(target)
  return (
    <Surface pad={pad} gap="md" tone="plain" place="shrink-0" look="wrap-anywhere">
      {!trusted && !pending ? (
        <>
          <h3 className="text-sm font-semibold">Keep your P2P identity in an app you trust</h3>
          <p className="text-sm">
            {p2pTrustText(
              shellInfo() || typeof window === 'undefined' ? null : window.location.host
            )}
          </p>
          <DialogActions onCancel={cancel} size="md" wrap>
            <Button
              variant="filled"
              size="md"
              disabled={busy}
              onClick={() => {
                if (restore || (fixedAccount && imported)) {
                  owner.current = identityOwner(target)
                  void submit(true)
                } else {
                  if (fromPhrase) owner.current = identityOwner(target)
                  trust(true)
                }
              }}
            >
              {busy ? 'Opening…' : 'I trust this app'}
            </Button>
          </DialogActions>
        </>
      ) : fromPhrase ? (
        <Stack gap="md">
          <p className="text-sm">
            The 24 words restore your P2P key. Contacts, servers and history stay on the original
            device, which can still use the identity.
          </p>
          <Stack as="label" gap="xs" text="sm">
            <span>Identity name</span>
            <NameInput maxLength={32} value={name} onChange={e => setName(e.target.value)} />
          </Stack>
          <PhraseInput p2p label="P2P phrase (24 words)" onWords={setWords} />
          <DialogActions onCancel={cancel} size="md" busy={busy}>
            <Button
              variant="filled"
              size="md"
              disabled={!name.trim() || !words || busy}
              onClick={() => void submit(false)}
            >
              {busy ? 'Restoring…' : 'Restore identity'}
            </Button>
          </DialogActions>
        </Stack>
      ) : !named && !pending ? (
        <Stack
          as="form"
          gap="md"
          onSubmit={e => {
            e.preventDefault()
            if (!canContinue) return
            owner.current = identityOwner(target)
            setNamed(true)
          }}
        >
          <Stack as="label" gap="xs" text="sm">
            <span>Attach to account</span>
            <NameSelect
              value={eligible.indexOf(target)}
              onChange={e => setTarget(eligible[Number(e.target.value)]!)}
            >
              {eligible.map((a, i) => (
                <option key={i} value={i}>
                  {a.store.getState().me?.username}@{new URL(a.conn.origin).host}
                </option>
              ))}
            </NameSelect>
          </Stack>
          <Stack as="label" gap="xs" text="sm">
            <span>Identity name</span>
            <NameInput
              enterKeyHint="next"
              maxLength={32}
              value={name}
              onChange={e => setName(e.target.value)}
            />
          </Stack>
          <DialogActions onCancel={cancel} size="md" wrap>
            <Button type="submit" variant="filled" size="md" disabled={!canContinue}>
              Continue
            </Button>
          </DialogActions>
        </Stack>
      ) : pending ? (
        <AccountProvider session={target}>
          <P2pProvider identity={pending.slot.app}>
            <P2pImport
              {...pending.data}
              enrolling
              onApplying={value => {
                applying.current = value
                if (active.current) setBusy(value)
                else if (!value && reserved.current) void reserved.current.cancel()
              }}
              onImported={() => finish(pending.slot)}
            />
          </P2pProvider>
        </AccountProvider>
      ) : (
        <>
          {!imported && (
            <>
              <p className="text-sm">
                Your identity stays on this device. Open Transfer P2P to save your 24 words or take
                your identity to another device.
              </p>
              <p className="text-sm">
                On iPhone and iPad, Safari may delete this data after 7 days without a visit.
                Install the app to keep it longer.
              </p>
              {choices.map(choice => (
                <Button
                  variant="filled"
                  size="md"
                  key={choice}
                  disabled={busy}
                  onClick={() => void submit(false)}
                >
                  Create without a recovery phrase
                </Button>
              ))}
            </>
          )}
          <ActionGrid label="Use an existing P2P identity">
            <Button size="md" disabled={busy} onClick={() => void submit(true)}>
              Import {imported ? 'this identity' : 'a .rchat file'}
            </Button>
            {!imported && target.store.getState().settings.device_move !== false && (
              <Button
                size="md"
                disabled={busy}
                onClick={() => {
                  cancel()
                  source.store.getState().openDialog({ kind: 'move', role: 'new' })
                }}
              >
                Move from another device
              </Button>
            )}
          </ActionGrid>
        </>
      )}
      {error && (
        <p role="alert" className="text-sm">
          {error}
        </p>
      )}
      {(named || pending) && (
        <Button size="md" place="self-end" disabled={busy} onClick={cancel}>
          Cancel
        </Button>
      )}
    </Surface>
  )
}
