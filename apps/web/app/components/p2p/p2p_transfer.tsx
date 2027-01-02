'use client'
import { Covered } from '../covered'
import { Name } from '../name'
import { p2pName } from '../../lib/names'
import { Button, CheckRow, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'

import { useEffect, useRef, useState } from 'react'
import { client } from '../../lib/client/client'
import { useStore } from '../../lib/store'
import { type FilesPart, type Unlocked } from '../../lib/p2p/app'
import { ready as cryptoReady } from '../../lib/crypto/load'
import {
  Cancelled,
  summaryText,
  whileSlow,
  type BackupBinding,
  type P2pSection,
} from '../../lib/p2p/transfer'
import { fmtSize } from '../../lib/bytes'
import { FieldError } from '../ui'
import { PassphrasePair, SlowNote, type PassPair } from '../passphrase_fields'
import { SettingNotes } from '../settings_fields'

// The P2P part of Sync config: an encrypted copy of the identity and history for moving to a
// new device, and its import.

export interface PassState extends PassPair {
  // Downloaded (and sent) files go along too.
  files?: boolean
}

// Off by default, with the size shown. Any size: the files are streamed into the file.
function FilesOption({ value, onChange }: { value: boolean; onChange: (on: boolean) => void }) {
  const identity = useP2pApp()!
  const { p2pTransfer } = identity

  const [size, setSize] = useState<number | null>(null)
  useEffect(() => {
    let live = true
    void p2pTransfer.filesSize().then(n => live && setSize(n))
    return () => {
      live = false
    }
  }, [])
  return (
    <CheckRow
      checked={value}
      disabled={size === 0}
      onChange={onChange}
      data-p2p-include-files
      label={
        <>
          Include downloaded attachments{' '}
          {size !== null && (
            <span className="inline-block text-xs text-on-surface-variant tabular-nums">
              ({fmtSize(size)})
            </span>
          )}
        </>
      }
      line="Files you sent go too, in the downloaded file only (not the text or QR code). Without this, the new device downloads them again from contacts who have them."
    />
  )
}

// Loads the crypto module that makes the passphrase key once the user gets to the passphrase
// (`wanted`).
const usePreloadKdf = (wanted: boolean) =>
  useEffect(() => {
    if (wanted) void cryptoReady().catch(() => {})
  }, [wanted])

function P2pExportOptionBody({
  on,
  onToggle,
  value,
  onChange,
}: {
  on: boolean
  onToggle?: (on: boolean) => void
  value: PassState
  onChange: (v: PassState) => void
}) {
  const identity = useP2pApp()!
  const { p2p } = identity

  usePreloadKdf(on)
  return (
    <Stack gap="none">
      {onToggle && (
        <CheckRow checked={on} onChange={onToggle} label="Include P2P identity and history" />
      )}
      {on && (
        <>
          <SettingNotes>
            <p className="text-xs text-on-surface-variant">
              Encrypted with a passphrase. Anyone with the file and the passphrase can use your P2P
              identity. Sending pauses here after the export, and stops for good once the new device
              has it. Never in share links. This is for moving, not for a lost or stolen device:
              reset your identity for that. Scheduled messages stay on this device.
            </p>
            <PassphrasePair
              value={value}
              onChange={v => onChange({ ...value, ...v })}
              limits={p2p.limits().transfer}
            />
          </SettingNotes>
          <FilesOption value={!!value.files} onChange={files => onChange({ ...value, files })} />
        </>
      )}
    </Stack>
  )
}

const caseText = {
  new: 'This browser takes over the identity. Contacts see that you moved to a new device, and the old browser stops sending.',
  merge: 'This browser already has this identity. Contacts and history are merged.',
  replace:
    'This browser has a different P2P identity. Replacing it deletes that identity, its contacts and its history from this browser for good. Export it first if you still need it.',
}

function P2pImportBody({
  section,
  backup,
  files = null,
  enrolling = false,
  onImported,
  onApplying,
}: {
  section: P2pSection
  backup?: BackupBinding
  files?: FilesPart | null
  enrolling?: boolean
  onImported?: () => void
  onApplying?: (busy: boolean) => void
}) {
  const identity = useP2pApp()!
  const { p2pTransfer, p2p } = identity
  const signedIn = useStore(s => s.me !== null)
  const ask = useStore(s => s.askConfirm)
  const closeDialog = useStore(s => s.closeDialog)
  const elsewhere = useP2p(s => s.elsewhere)
  const [pass, setPass] = useState('')
  const [busy, setBusy] = useState<'unlock' | 'apply' | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [unlocked, setUnlocked] = useState<Unlocked | null>(null)
  const [done, setDone] = useState<string | null>(null)
  const [read, setRead] = useState(0)
  const stop = useRef<AbortController | null>(null)
  const [late, setLate] = useState(false)
  usePreloadKdf(signedIn)
  useEffect(() => () => stop.current?.abort(), [])

  const unlock = async () => {
    const ctl = new AbortController()
    stop.current = ctl
    setBusy('unlock')
    setError(null)
    try {
      const watch = { signal: ctl.signal }
      const result = await whileSlow(
        p2pTransfer.unlock(section, pass, files, watch, backup),
        setLate
      )
      if (
        enrolling &&
        (result.kind !== 'new' ||
          client.book
            .getState()
            .instances.some(i =>
              i.accounts.some(a => a.identities.some(peer => peer.ik === result.summary.ik))
            ) ||
          client
            .live()
            .some(a =>
              a.identities
                .list()
                .some(peer => peer !== identity && peer.useP2p.getState().ik === result.summary.ik)
            ))
      )
        throw Error('This identity already belongs to a saved account on this device')
      setUnlocked(result)
      setPass('')
    } catch (e) {
      if (!(e instanceof Cancelled)) setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(null)
    }
  }

  const apply = async (u: Unlocked) => {
    onApplying?.(true)
    setBusy('apply')
    setError(null)
    setRead(0)
    let out: Awaited<ReturnType<typeof p2pTransfer.apply>>
    try {
      out = await p2pTransfer.apply(u, setRead)
      if (!out.ok) throw Error(out.error)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
      return
    } finally {
      onApplying?.(false)
      setBusy(null)
    }
    setUnlocked(null)
    onImported?.()
    const f = out.res.files
    const filesText = !f
      ? ''
      : ` ${f.files.toLocaleString('en-US')} ${f.files === 1 ? 'file' : 'files'} added${
          f.skipped ? `, ${f.skipped.toLocaleString('en-US')} skipped (damaged)` : ''
        }.${f.complete ? '' : ' The file was cut short: download the rest again from contacts.'}`
    setDone(
      (out.res.kind === 'merge'
        ? `Merged. ${out.res.events.toLocaleString('en-US')} new events.`
        : 'Imported. Contacts reach you here the next time they connect.') + filesText
    )
  }

  const confirmApply = (u: Unlocked) =>
    u.kind === 'replace'
      ? ask({
          title: "Replace this browser's P2P identity?",
          body: 'Its contacts and history are deleted from this browser and cannot be recovered.',
          confirm: 'Replace',
          action: () => void apply(u),
        })
      : void apply(u)

  return (
    <Surface as="section" aria-label="P2P identity" pad="md" gap="md" look="wrap-anywhere">
      <p className="text-sm font-medium text-on-surface">
        {backup ? 'Restore P2P identity' : 'P2P identity and history'}
      </p>
      {!signedIn ? (
        <p className="text-sm text-on-surface-variant">Sign in to import a P2P identity.</p>
      ) : done ? (
        <Row gap="sm" wrap>
          <p role="status" className="text-sm text-on-surface">
            {done}
          </p>
          <Button
            onClick={() => {
              closeDialog()
              p2p.openHome()
            }}
          >
            Open P2P
          </Button>
        </Row>
      ) : !unlocked ? (
        <Row
          as="form"
          onSubmit={e => {
            e.preventDefault()
            if (pass && !busy) void unlock()
          }}
          gap="sm"
          align="stretch"
          wrap
        >
          <TextField
            basis={48}
            type="password"
            autoComplete="current-password"
            value={pass}
            onChange={e => setPass(e.target.value)}
            placeholder="Passphrase"
            label="Passphrase for the P2P data"
            labelShown={false}
          />
          <Button type="submit" variant="filled" size="md" disabled={!pass || busy !== null}>
            {busy !== 'unlock' ? 'Unlock' : 'Unlocking…'}
          </Button>
          {!enrolling && busy === 'unlock' && (
            <Button size="md" onClick={() => stop.current?.abort()}>
              Cancel
            </Button>
          )}
          {busy === 'unlock' && late && (
            <Stack gap="none" place="w-full">
              <SlowNote />
            </Stack>
          )}
        </Row>
      ) : (
        <Stack gap="sm">
          <Covered what="preview" as="p" data-p2p-preview look="text-sm text-on-surface">
            {enrolling && <Name of={p2pName(unlocked.summary.name, true)} after=" · " />}
            {summaryText(unlocked.summary)}
          </Covered>
          <p
            className={`text-xs ${unlocked.kind === 'replace' ? 'text-error' : 'text-on-surface-variant'}`}
          >
            {unlocked.already
              ? 'This file was already imported here. Nothing changes.'
              : caseText[unlocked.kind]}
          </p>
          {elsewhere ? (
            <Row role="status" gap="md" wrap>
              <p className="text-sm">P2P is open in another tab. Use it here to import.</p>
              <Button onClick={() => p2p.useHere()}>Use here</Button>
            </Row>
          ) : (
            <Row gap="sm" align="stretch" wrap>
              <Button
                variant={unlocked.kind === 'replace' ? 'danger' : 'filled'}
                size="md"
                disabled={busy !== null}
                onClick={() => confirmApply(unlocked)}
              >
                {busy === 'apply' && read > 0 ? (
                  <span className="tabular-nums">
                    Importing files <span className="inline-block">({fmtSize(read)})…</span>
                  </span>
                ) : busy === 'apply' ? (
                  'Importing…'
                ) : unlocked.kind === 'merge' ? (
                  'Merge'
                ) : unlocked.kind === 'replace' ? (
                  'Replace'
                ) : backup ? (
                  'Restore identity'
                ) : (
                  'Import'
                )}
              </Button>
              {!enrolling && (
                <Button size="md" disabled={busy !== null} onClick={() => setUnlocked(null)}>
                  Cancel
                </Button>
              )}
            </Row>
          )}
        </Stack>
      )}
      <FieldError message={error} />
    </Surface>
  )
}

export const P2pExportOption = withP2pIdentity(P2pExportOptionBody)
export const P2pImport = withP2pIdentity(P2pImportBody)
