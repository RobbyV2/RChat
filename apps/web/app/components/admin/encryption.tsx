'use client'

import { Covered } from '../covered'
import { ask, sendTo } from '../../lib/asks'
import { Loaded, useSource } from '../loaded'
import { KeyRound, TriangleAlert } from 'lucide-react'
import { useCallback, useEffect, useState, type ReactNode } from 'react'
import {
  BACKUP_WARNING,
  COPIES_HINT,
  COPIES_LABEL,
  EVERYWHERE,
  EVERYWHERE_CONFIRM,
  KEY_SAVED,
  KEY_SAVED_CONFIRM,
  PINNED_NOTE,
  REQUIRE_SERVER,
  REQUIRE_SERVER_HINT,
  REQUIRE_SITE,
  REQUIRE_SITE_HINT,
  ROTATE,
  ROTATE_CONFIRM,
  UNSEAL,
  UNSEAL_CONFIRM,
  UNSEAL_SERVER_CONFIRM,
  fingerprints,
  jobPlace,
  keySavedLine,
  keySourceLine,
  keptLines,
  keySourceNote,
  lostKeys,
  lostWarning,
  parseAdminEncryption,
  placesLine,
  readinessLine,
  resetWarning,
  rotating,
  rotationLine,
  runningJob,
  unreadableLine,
  type AdminEncryption,
} from '../../lib/admin_encryption'
import { useAccount } from '../../lib/client/react'
import { ROW_INSET } from '../../lib/layout'
import { jobText, serverPlace } from '../../lib/sealing'
import { Button, Pill, SectionHeading } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import type { ReAuthBody, StoredSeal } from '../../lib/types'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { useSealJob } from '../server_storage'
import { SettingSwitch } from '../settings_fields'
import { PageHeading, PageRow } from '../settings_page'
import { time } from '../../lib/platform/time'
import { SignInLinks } from '../sso/sign_in_methods'
import { Dialog } from '../ui'
import { ops } from '../../lib/asks'

function StatusGroup({
  title,
  children,
  controls,
}: {
  title: string
  children: ReactNode
  controls?: ReactNode
}) {
  return (
    <Stack as="section" gap="2xs">
      <PageHeading>{title}</PageHeading>
      <Inset pad={ROW_INSET.pad} inset="sides" gap="2xs" look="wrap-anywhere">
        {children}
      </Inset>
      {controls}
    </Stack>
  )
}

function Warning({ kind, children }: { kind: string; children: ReactNode }) {
  return (
    <Surface as="p" role="alert" data-warning={kind} tone="error" radius="lg" pad="md">
      <Row as="span" gap="sm" align="start">
        <TriangleAlert size={18} aria-hidden className="shrink-0" />
        <span className="min-w-0 text-sm break-words">{children}</span>
      </Row>
    </Surface>
  )
}

// Switches and buttons supply their own inset beside the status information.
export function EncryptionStatus({
  view,
  now = time().now(),
  keyAction,
  storage,
  jobActions,
  rotateAction,
}: {
  view: AdminEncryption
  now?: number
  keyAction?: ReactNode
  storage?: ReactNode
  jobActions?: ReactNode
  rotateAction?: ReactNode
}) {
  const prints = fingerprints(view)
  const lost = lostKeys(view)
  const note = keySourceNote(view)
  const reset = resetWarning(view, now)
  const unreadable = unreadableLine(view)
  return (
    <Stack gap="md">
      {view.needs_backup && <Warning kind="backup">{BACKUP_WARNING}</Warning>}
      {lost.length > 0 && <Warning kind="lost">{lostWarning(lost)}</Warning>}
      {reset !== null && <Warning kind="reset">{reset}</Warning>}
      <StatusGroup
        title="Key source"
        controls={
          <>
            {keyAction}
            {prints.length === 0 && view.database_key && rotateAction}
          </>
        }
      >
        <Row as="p" gap="sm">
          <KeyRound size={16} aria-hidden className="shrink-0 text-on-surface-variant" />
          <span data-key-source={view.source} className="min-w-0 text-sm break-words">
            {keySourceLine(view)}
          </span>
        </Row>
        {view.kms !== null && (
          <p data-kms className="min-w-0 font-mono text-xs break-all text-on-surface-variant">
            {view.kms}
          </p>
        )}
        {view.key_file !== null && (
          <p className="min-w-0 font-mono text-xs break-all text-on-surface-variant">
            {view.key_file}
          </p>
        )}
        {note !== null && <p className="text-xs text-on-surface-variant">{note}</p>}
        {keptLines(view).map(line => (
          <p key={line} data-kept className="text-xs text-on-surface-variant">
            {line}
          </p>
        ))}
        {view.source === 'file' && view.backed_up_at !== null && (
          <p data-backed-up className="text-xs text-on-surface-variant">
            {keySavedLine(view.backed_up_at, now)}
          </p>
        )}
        {prints.length === 0 && view.database_key && view.rotation && (
          <p role="status" data-rotation className="text-sm">
            {rotationLine(view.rotation)}
          </p>
        )}
      </StatusGroup>
      {prints.length > 0 && (
        <StatusGroup title="Key fingerprints" controls={rotateAction}>
          <Stack as="ul" gap="2xs">
            {prints.map(p => (
              <Row as="li" key={p.id} gap="sm" wrap>
                <span className="min-w-0 font-mono text-sm break-all">{p.id}</span>
                <span className="font-mono text-sm text-on-surface-variant">{p.print}</span>
                {p.current && <Pill tone="outline">In use</Pill>}
              </Row>
            ))}
          </Stack>
          <p className="text-xs text-on-surface-variant">If a key leaked, rotate data keys too.</p>
          {view.rotation && (
            <p role="status" data-rotation className="text-sm">
              {rotationLine(view.rotation)}
            </p>
          )}
        </StatusGroup>
      )}
      <StatusGroup title="Encrypted storage" controls={storage}>
        <p className="text-sm">{readinessLine(view)}</p>
        <p className="text-sm">{placesLine(view)}</p>
        {unreadable !== null && (
          <p data-unreadable className="text-sm text-error">
            {unreadable}
          </p>
        )}
        <p className="text-xs text-on-surface-variant">
          Where it is on, messages are stored encrypted with a key this site keeps. This is not
          end-to-end encryption.
        </p>
      </StatusGroup>
      <StatusGroup title="Stored messages" controls={jobActions}>
        {view.jobs.length === 0 ? (
          <p className="text-sm text-on-surface-variant">Nothing was encrypted or decrypted yet.</p>
        ) : (
          <Stack as="ul" gap="2xs">
            {view.jobs.map(job => {
              const where = jobPlace(job.place)
              return (
                <Row as="li" key={job.id} data-job={job.state} gap="sm" align="baseline" wrap>
                  <Covered what="place" on={where.name} look="min-w-0 text-sm break-words">
                    {where.text}
                  </Covered>
                  <span className="min-w-0 text-sm text-on-surface-variant">{jobText(job)}</span>
                </Row>
              )
            })}
          </Stack>
        )}
      </StatusGroup>
    </Stack>
  )
}

interface Confirming {
  title: string
  body: string
  purpose: 'seal-data' | 'seal-setting' | 'keys-saved' | 'rotate-keys'
  context: string
  run(body: ReAuthBody): Promise<unknown>
}

// A step that needs a confirmation of who you are: what it does, then the confirmation.
function ReAuthDialog({
  step,
  onClose,
  onDone,
}: {
  step: Confirming
  onClose(): void
  onDone(): void
}) {
  return (
    <Dialog full title={step.title} onClose={onClose}>
      <Stack gap="md">
        <p className="text-sm text-on-surface">{step.body}</p>
        <SignInLinks>
          {(links, list) => (
            <>
              {list.notice}
              <ReAuthPrompt
                purpose={step.purpose}
                context={step.context}
                links={links ?? []}
                onBody={async body => {
                  await step.run(body)
                  onDone()
                }}
              />
            </>
          )}
        </SignInLinks>
      </Stack>
    </Dialog>
  )
}

// A switch's word in the context its confirmation signs.
const onOff = (on: boolean) => (on ? 'on' : 'off')

// The site-wide switches: requiring encryption, and saying every copy runs this build. Each
// change asks for a confirmation first.
function StorageSwitches({
  view,
  confirm,
}: {
  view: AdminEncryption
  confirm(step: Confirming): void
}) {
  const owner = useAccount()
  const { on, pinned } = view.required
  return (
    <Stack gap="none">
      <SettingSwitch
        label={REQUIRE_SITE}
        hint={pinned ? PINNED_NOTE : REQUIRE_SITE_HINT}
        value={on}
        disabled={pinned}
        onChange={next =>
          confirm({
            title: REQUIRE_SITE,
            body: REQUIRE_SITE_HINT,
            purpose: 'seal-setting',
            context: `required:${onOff(next)}`,
            run: body =>
              sendTo(
                owner,
                ask.call(ops.admin_require_encryption, { body: { on: next, reauth: body } })
              ),
          })
        }
      />
      {view.copies_confirmed !== null && (
        <SettingSwitch
          label={COPIES_LABEL}
          hint={COPIES_HINT}
          value={view.copies_confirmed}
          onChange={next =>
            confirm({
              title: COPIES_LABEL,
              body: COPIES_HINT,
              purpose: 'seal-setting',
              context: `copies:${onOff(next)}`,
              run: body =>
                sendTo(
                  owner,
                  ask.call(ops.admin_confirm_copies, { body: { confirmed: next, reauth: body } })
                ),
            })
          }
        />
      )}
    </Stack>
  )
}

// The status with its controls; asked again every two seconds while a job or a rotation runs.
function EncryptionControls({ view, reload }: { view: AdminEncryption; reload(): void }) {
  const owner = useAccount()
  const [step, setStep] = useState<Confirming | null>(null)
  const busy = runningJob(view) || rotating(view)
  useEffect(() => {
    if (!busy) return
    return time().every(2000, reload)
  }, [busy, reload])
  const job = (place: string, direction: 'seal' | 'unseal') => (body: ReAuthBody) =>
    sendTo(owner, ask.call(ops.start_job, { body: { place, direction, reauth: body } }))
  const keyAction = view.source === 'file' && (
    <Row gap="sm" wrap>
      <Button
        onClick={() =>
          setStep({
            title: KEY_SAVED,
            body: KEY_SAVED_CONFIRM,
            purpose: 'keys-saved',
            context: '',
            run: body =>
              sendTo(owner, ask.call(ops.admin_keys_backed_up, { body: { reauth: body } })),
          })
        }
      >
        {KEY_SAVED}
      </Button>
    </Row>
  )
  const jobActions = (
    <Row gap="xs" wrap lineGap="none">
      <Button
        onClick={() =>
          setStep({
            title: EVERYWHERE,
            body: EVERYWHERE_CONFIRM,
            purpose: 'seal-data',
            context: 'seal:*',
            run: job('*', 'seal'),
          })
        }
      >
        {EVERYWHERE}
      </Button>
      <Button
        onClick={() =>
          setStep({
            title: UNSEAL,
            body: UNSEAL_CONFIRM,
            purpose: 'seal-data',
            context: 'unseal:*',
            run: job('*', 'unseal'),
          })
        }
      >
        {UNSEAL}
      </Button>
    </Row>
  )
  const rotateAction = (
    <Row gap="sm" wrap>
      <Button
        disabled={rotating(view)}
        onClick={() =>
          setStep({
            title: ROTATE,
            body: ROTATE_CONFIRM,
            purpose: 'rotate-keys',
            context: '',
            run: body => sendTo(owner, ask.call(ops.admin_rotate_keys, { body: { reauth: body } })),
          })
        }
      >
        {ROTATE}
      </Button>
    </Row>
  )
  return (
    <>
      <EncryptionStatus
        view={view}
        keyAction={keyAction}
        storage={<StorageSwitches view={view} confirm={setStep} />}
        jobActions={jobActions}
        rotateAction={rotateAction}
      />
      {step && (
        <ReAuthDialog
          step={step}
          onClose={() => setStep(null)}
          onDone={() => {
            setStep(null)
            reload()
          }}
        />
      )}
    </>
  )
}

export function EncryptionSection() {
  const owner = useAccount()
  const [load, source] = useSource(async () => {
    const view = parseAdminEncryption(await sendTo(owner, ask.call(ops.admin_encryption, {})))
    if (!view) throw new Error('The key status came back in a form this page cannot read')
    return view
  }, [owner])
  const reload = useCallback(() => source.refresh(), [source])
  return (
    <PageRow id="keys">
      <Loaded load={load} what="the key status">
        {view => <EncryptionControls view={view} reload={reload} />}
      </Loaded>
    </PageRow>
  )
}

// "Require encryption" for one server and decrypting what it stored, on its admin page.
export function ServerEncryption({
  server,
  seal,
  refresh,
}: {
  server: string
  seal: StoredSeal | undefined
  refresh(): void
}) {
  const owner = useAccount()
  const place = serverPlace(server)
  const { job, refresh: again } = useSealJob(place, 'unseal')
  const [step, setStep] = useState<Confirming | null>(null)
  const forced = seal?.server_forced === true
  const turn = (on: boolean) =>
    setStep({
      title: REQUIRE_SERVER,
      body: REQUIRE_SERVER_HINT,
      purpose: 'seal-setting',
      context: `server:${server}:${onOff(on)}`,
      run: body =>
        sendTo(
          owner,
          ask.call(ops.admin_require_server_encryption, {
            path: { name: server },
            body: { on, reauth: body },
          })
        ),
    })
  return (
    <>
      <SectionHeading as="p">Encrypted storage</SectionHeading>
      <SettingSwitch
        label={REQUIRE_SERVER}
        hint={REQUIRE_SERVER_HINT}
        value={forced}
        disabled={seal === undefined}
        onChange={turn}
      />
      {job && (
        <p role="status" className="text-xs text-on-surface">
          {jobText(job)}
        </p>
      )}
      <Row gap="sm">
        <Button
          onClick={() =>
            setStep({
              title: UNSEAL,
              body: UNSEAL_SERVER_CONFIRM,
              purpose: 'seal-data',
              context: `unseal:${place}`,
              run: body =>
                sendTo(
                  owner,
                  ask.call(ops.start_job, { body: { place, direction: 'unseal', reauth: body } })
                ),
            })
          }
        >
          {UNSEAL}
        </Button>
      </Row>
      {step && (
        <ReAuthDialog
          step={step}
          onClose={() => setStep(null)}
          onDone={() => {
            setStep(null)
            again()
            refresh()
          }}
        />
      )}
    </>
  )
}
