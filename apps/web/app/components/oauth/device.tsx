'use client'

import { useEffect, useRef, useState } from 'react'
import type { DeviceReview, LinkedProvider, ReAuthBody } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useStore, useAccount } from '../../lib/client/react'
import {
  confirmDevice,
  decision,
  typedDeviceCode,
  type PermissionChoice,
} from '../../lib/identity/device'
import { handleName } from '../../lib/names'
import { errorText } from '../../lib/slices/ctx'
import { ReAuthPrompt } from '../backup_phrase/reauth_prompt'
import { Button, TextField } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { SignInLinks } from '../sso/sign_in_methods'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, FieldError } from '../ui'
import { ReportApplication } from './report_application'
import { ApplicationIdentity, ApplicationPermissions } from './application_permissions'

function Review({
  review,
  links,
  finish,
  reset,
}: {
  review: DeviceReview
  links: LinkedProvider[]
  finish(approved: boolean): void
  reset(): void
}) {
  const account = useAccount()
  const me = useStore(s => s.me)
  const current = useConfirmation()
  const { run, busy, error } = useAction()
  const heading = useRef<HTMLHeadingElement>(null)
  const [choice, change] = useState<PermissionChoice>({
    scopes: review.selected_scopes,
    servers: [],
    webhook: null,
  })
  const [confirm, setConfirm] = useState(false)
  useEffect(() => heading.current?.focus(), [])
  const submit = async (approved: boolean, reauth?: ReAuthBody) => {
    if (!current()) return
    await sendTo(
      account,
      ask.call(ops.decide_device, {
        body: { user_code: review.user_code, decision: decision(choice, approved, reauth) },
      })
    )
    if (current()) finish(approved)
  }
  const decide = (yes: boolean) => void run(() => submit(yes), { text: errorText })
  const needsChannel = choice.scopes.includes('webhook.incoming') && !choice.webhook
  if (!me) return null
  const app = review.application
  return (
    <Stack gap="md">
      <h2 tabIndex={-1} ref={heading} className="text-lg font-medium">
        {review.device} wants to sign in as <Name of={handleName(me.username, true)} />
      </h2>
      <Surface tone="low" radius="lg" pad="md" gap="sm">
        <p>
          Started {review.started} {review.started === 1 ? 'second' : 'seconds'} ago from{' '}
          <Covered what="address">{review.place}</Covered>
        </p>
        {review.other_network && (
          <p role="alert" className="font-medium text-error">
            This sign-in started on a different network than yours.
          </p>
        )}
        <p>
          Check that the other device shows{' '}
          <Covered as="code" what="secret" look="font-mono text-lg tracking-wider">
            {review.user_code}
          </Covered>
        </p>
      </Surface>
      <p className="font-medium">{review.warning}</p>
      {app && (
        <>
          <ApplicationIdentity application={app} />
          <ReportApplication application={app} />
        </>
      )}
      <Stack as="fieldset" gap="md" disabled={busy || confirm}>
        {app && (
          <ApplicationPermissions
            available={review.scopes}
            optional={review.optional_scopes}
            choice={choice}
            change={change}
          />
        )}
        {!confirm && (
          <Row wrap gap="sm" justify="end">
            <Button onClick={reset}>Use another code</Button>
            <Button variant="danger" onClick={() => decide(false)}>
              Deny
            </Button>
            <Button
              variant="filled"
              disabled={needsChannel}
              onClick={() => {
                if (confirmDevice(review, choice.scopes)) setConfirm(true)
                else decide(true)
              }}
            >
              Approve
            </Button>
          </Row>
        )}
      </Stack>
      {confirm && (
        <Stack gap="sm">
          <p>Confirm your identity to approve this sign-in.</p>
          <ReAuthPrompt
            purpose={app ? 'application_consent' : 'approve_device_sign_in'}
            context={app?.id ?? review.user_code.replace('-', '')}
            links={links}
            onBody={reauth => submit(true, reauth)}
          />
          <Button place="self-start" onClick={() => setConfirm(false)}>
            Back
          </Button>
        </Stack>
      )}
      {error && <FieldError message={error} />}
    </Stack>
  )
}

export function DeviceApproval({ close }: { close(): void }) {
  const account = useAccount()
  const current = useConfirmation()
  const { run, busy, error, fail } = useAction()
  const [entry, type] = useState('')
  const [review, setReview] = useState<DeviceReview | null>(null)
  const [answer, finish] = useState<boolean | null>(null)
  const code = typedDeviceCode(entry)
  const check = () =>
    void run(
      async () => {
        if (!current()) return
        if (!code) throw new Error('Enter the eight letters shown on the other device.')
        const response = await sendTo(
          account,
          ask.call(ops.review_device, { body: { user_code: code } })
        )
        if (current()) {
          type('')
          setReview(response)
        }
      },
      { text: errorText }
    )
  if (answer !== null)
    return (
      <Stack gap="md">
        <p role="status">
          {answer ? 'Sign-in approved. Continue on the other device.' : 'Sign-in denied.'}
        </p>
        <Button place="self-end" variant="filled" onClick={close}>
          Done
        </Button>
      </Stack>
    )
  if (review)
    return (
      <SignInLinks>
        {(links, list) => (
          <>
            {list.notice}
            <Review
              review={review}
              links={links ?? []}
              finish={finish}
              reset={() => setReview(null)}
            />
          </>
        )}
      </SignInLinks>
    )
  return (
    <form
      onSubmit={e => {
        e.preventDefault()
        check()
      }}
    >
      <Stack gap="md">
        <TextField
          label="Type the code shown on the device"
          placeholder="XXXX-XXXX"
          autoCapitalize="characters"
          autoComplete="off"
          spellCheck={false}
          maxLength={128}
          value={entry}
          disabled={busy}
          onChange={e => {
            type(e.target.value)
            fail(null)
          }}
        />
        {error && <FieldError message={error} />}
        <Row gap="sm" justify="end">
          <Button type="button" onClick={close} disabled={busy}>
            Cancel
          </Button>
          <Button type="submit" variant="filled" disabled={busy || !entry.trim()}>
            Continue
          </Button>
        </Row>
      </Stack>
    </form>
  )
}

export function ApproveDeviceButton() {
  const dialog = useStore(s => s.activeDialog)
  const [open, show] = useState(
    () => dialog?.kind === 'settings' && dialog.focus === 'approve_device_sign_in'
  )
  const close = () => show(false)
  return (
    <>
      <Button place="self-start" onClick={() => show(true)}>
        Approve a sign-in on another device
      </Button>
      {open && (
        <Dialog layer="confirm" title="Approve a sign-in" onClose={close}>
          <DeviceApproval close={close} />
        </Dialog>
      )}
    </>
  )
}
