'use client'

import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { CloudUpload, Fingerprint } from 'lucide-react'
import type { BackupEntry } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { fmtSize } from '../../lib/bytes'
import { client } from '../../lib/client/client'
import { identityRecords } from '../../lib/client/identity_enrollment'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { useAccount, useStore } from '../../lib/client/react'
import { setupRequired } from '../../lib/identity/protections'
import { accountLabel, instanceAddress, p2pKey, p2pName, unnamed } from '../../lib/names'
import { listBackups, offersBackups } from '../../lib/p2p/backup'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Banner, BannerAction } from '../banner'
import { Button, CheckRow } from '../controls'
import { ActionGrid, Row, Stack, Surface } from '../layout'
import { Loaded, Refreshed, useAccountSource, useAction } from '../loaded'
import { Name } from '../name'
import { PassphrasePair, passPairProblem } from '../passphrase_fields'
import { SignInLinks } from '../sso/sign_in_methods'
import { DialogActions, FieldError, TopDialog } from '../ui'
import { IdentityEnrollment } from './identity_enrollment'

export function P2pSetup() {
  const app = useP2pApp()
  if (!app) return null
  return (
    <ActionGrid label="Set up P2P">
      <Button
        icon={Fingerprint}
        variant="tonal"
        size="md"
        onClick={() => {
          app.owner.identities.show(app)
          app.p2p.openDialog({ kind: 'enable' })
        }}
      >
        Turn on P2P
      </Button>
      <BackupButton setup />
    </ActionGrid>
  )
}

export function BackupButton({ setup = false }: { setup?: boolean }) {
  const app = useP2pApp()
  const offered = useStore(offersBackups)
  if (!offered || !app) return null
  return (
    <Button
      icon={CloudUpload}
      size={setup ? 'md' : 'sm'}
      variant="tonal"
      onClick={() => {
        app.owner.identities.show(app)
        app.p2p.openDialog({ kind: 'backups' })
      }}
    >
      P2P backups
    </Button>
  )
}

function SaveBackup({
  ik,
  latest,
  cancel,
  saved,
}: {
  ik: string
  latest: number
  cancel(): void
  saved(): void
}) {
  const app = useP2pApp()!
  const name = useP2p(s => s.name)
  const [trusted, trust] = useState(false)
  const [history, include] = useState(false)
  const [value, setValue] = useState({ pass: '', again: '' })
  const { run, busy, error } = useAction()
  const stop = useRef<AbortController | null>(null)
  useEffect(() => () => stop.current?.abort(), [])
  const limits = app.p2p.limits().transfer
  const ready = trusted && !busy && !passPairProblem(value, limits)
  const save = () =>
    run(async () => {
      const ctl = new AbortController()
      stop.current = ctl
      await app.p2pTransfer.backup(ik, latest, value.pass, history, ctl.signal)
      if (!ctl.signal.aborted) saved()
    })
  return (
    <Stack
      as="form"
      gap="md"
      onSubmit={event => {
        event.preventDefault()
        if (ready) void save()
      }}
    >
      <p className="text-sm">
        Back up <Name of={p2pName(name, true)} /> and your contacts. This site can link your public
        P2P key to your account. Your device encrypts the copy before uploading it.
      </p>
      <CheckRow
        checked={history}
        disabled={busy}
        onChange={include}
        label="Include P2P servers and chat history"
        line="Attachments and scheduled messages stay on this device."
      />
      <CheckRow
        checked={trusted}
        disabled={busy}
        onChange={trust}
        label={
          <>
            I trust <Name of={instanceAddress(app.owner.conn.host)} /> to keep this encrypted copy
          </>
        }
      />
      {trusted && (
        <Stack as="fieldset" disabled={busy} gap="sm">
          <p className="text-sm">
            Choose a separate passphrase. Anyone with the copy and passphrase can act as you. Keep
            it safe for your next login.
          </p>
          <PassphrasePair value={value} onChange={setValue} limits={limits} />
        </Stack>
      )}
      <FieldError message={error} />
      <DialogActions size="md" onCancel={cancel}>
        <Button type="submit" size="md" variant="filled" disabled={!ready}>
          {busy ? 'Saving…' : 'Save backup'}
        </Button>
      </DialogActions>
    </Stack>
  )
}

type Choice =
  { kind: 'delete' | 'restore'; entry: BackupEntry } | { kind: 'save'; ik: string; latest: number }

export function BackupDialog() {
  const app = useP2pApp()!
  const account = useAccount()
  const me = useStore(s => s.me)
  const allowed = useStore(offersBackups)
  const uploads = useStore(s => s.settings.p2p_backup)
  const ik = useP2p(s => (s.movedAt === null ? s.ik : null))
  const [choice, choose] = useState<Choice | null>(null)
  const [status, setStatus] = useState('')
  const [load, source] = useAccountSource(listBackups, [])
  const close = app.p2p.closeDialog
  if (!me || !allowed) return null
  const records = identityRecords(client.book.getState(), account.conn.origin, me.username)
  const back = () => choose(null)
  const done = (line: string) => {
    back()
    setStatus(line)
    source.refresh()
  }
  return (
    <TopDialog label="P2P backups" wide backdrop onCancel={close}>
      <Stack gap="md" look="wrap-anywhere">
        <h2 className="text-lg font-medium">P2P backups</h2>
        <p className="text-sm text-on-surface-variant">
          <Name of={accountLabel(me.username)} />@<Name of={instanceAddress(account.conn.host)} />
        </p>
        {choice?.kind === 'restore' ? (
          <IdentityEnrollment account={account} restore={choice.entry} cancel={close} pad="none" />
        ) : choice?.kind === 'delete' ? (
          <>
            <p>
              Delete every backup of <Name of={p2pKey(choice.entry.ik)} /> on this site? Copies on
              your devices stay in place.
            </p>
            <SignInLinks>
              {(links, list) => (
                <>
                  {list.notice}
                  <ReAuthPrompt
                    purpose="p2p-data"
                    context={choice.entry.ik}
                    links={links ?? []}
                    onBody={async reauth => {
                      await sendTo(
                        account,
                        ask.call(ops.delete_backup, {
                          path: { ik: choice.entry.ik },
                          body: { reauth },
                        })
                      )
                      done('Backups deleted.')
                    }}
                  />
                </>
              )}
            </SignInLinks>
            <Button onClick={back}>Cancel</Button>
          </>
        ) : choice?.kind === 'save' && uploads && ik === choice.ik ? (
          <SaveBackup
            ik={ik}
            latest={choice.latest}
            cancel={back}
            saved={() => done('Backup saved. Save a new copy after making changes.')}
          />
        ) : (
          <>
            {status && (
              <p role="status" className="text-sm">
                {status}
              </p>
            )}
            <Loaded load={load} what="P2P backups">
              {entries => (
                <>
                  {uploads && ik && (
                    <Button
                      size="md"
                      variant="filled"
                      onClick={() =>
                        choose({
                          kind: 'save',
                          ik,
                          latest: entries.find(e => e.ik === ik)?.version ?? 0,
                        })
                      }
                    >
                      Back up this identity
                    </Button>
                  )}
                  {!uploads && <p className="text-sm">New backups are off on this site.</p>}
                  {!entries.length && (
                    <p className="text-sm">
                      No backups yet.
                      {uploads &&
                        !ik &&
                        ' Save a copy from P2P on your other device, then reopen this list.'}
                    </p>
                  )}
                  {entries.map(entry => {
                    const local = records?.find(r => r.ik === entry.ik)
                    return (
                      <Surface key={entry.ik} pad="md" gap="sm" tone="low">
                        {local && <Name of={p2pName(local.name, true)} />}
                        <Name of={p2pKey(entry.ik)} look="font-mono text-xs" />
                        <p className="text-sm">
                          {new Date(entry.updated_at * 1000).toLocaleString()} ·{' '}
                          {fmtSize(entry.size)}
                        </p>
                        <Row gap="sm" wrap>
                          {local ? (
                            <span className="text-sm">On this device</span>
                          ) : (
                            <Button
                              variant="tonal"
                              onClick={() => choose({ kind: 'restore', entry })}
                            >
                              Restore
                            </Button>
                          )}
                          <Button
                            variant="danger"
                            onClick={() => choose({ kind: 'delete', entry })}
                          >
                            Delete backups
                          </Button>
                        </Row>
                      </Surface>
                    )
                  })}
                </>
              )}
            </Loaded>
            <Button place="self-end" onClick={close}>
              Close
            </Button>
          </>
        )}
      </Stack>
    </TopDialog>
  )
}

export function BackupOffer() {
  const app = useP2pApp()
  const shown = useSyncExternalStore(client.subscribe, client.shown, () => null)
  const eligible = useStore(
    s =>
      offersBackups(s) &&
      !!s.me &&
      !s.guest &&
      !s.signedOut &&
      !s.authExpired &&
      !setupRequired(s.me)
  )
  const enabled = useP2p(s => s.enabled)
  if (!eligible || !app || shown !== app.owner || enabled) return null
  return <RestoreNotice key={app.owner.renderKey} />
}

function RestoreNotice() {
  const app = useP2pApp()!
  const [load] = useAccountSource(listBackups, [], { delayMs: 250 })
  const [hidden, hide] = useState(false)
  const covered = useStore(s => !!s.activeDialog)
  const dialog = useP2p(s => s.dialog)
  if (hidden || covered || dialog) return null
  const dismiss = () => hide(true)
  return (
    <Refreshed load={load} known={[]} what="P2P backups">
      {entries =>
        entries.length > 0 && (
          <Banner
            tone="notice"
            dismiss={{ label: unnamed('Dismiss P2P backup reminder'), run: dismiss }}
            actions={
              <BannerAction
                onClick={() => {
                  dismiss()
                  app.p2p.openDialog({ kind: 'backups' })
                }}
              >
                Restore P2P
              </BannerAction>
            }
          >
            This account has an encrypted P2P backup.
          </Banner>
        )
      }
    </Refreshed>
  )
}
