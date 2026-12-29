'use client'

import { useState } from 'react'
import type { ReAuthBody } from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { useAccount } from '../../../lib/client/react'
import { sharing } from '../../../lib/platform'
import { Secret, TO_SCREEN } from '../../../lib/secret'
import { ReAuthPrompt } from '../../backup_phrase/reauth_prompt'
import { Button } from '../../controls'
import { Covered } from '../../covered'
import { Row, Stack } from '../../layout'
import { SignInLinks } from '../../sso/sign_in_methods'
import { useConfirmation } from '../../sso/use_confirmation'
import { Dialog } from '../../ui'

export function CopyValue({ text, label }: { text: string; label: string }) {
  const account = useAccount()
  const current = useConfirmation()
  const [note, setNote] = useState('')
  const copy = async () => {
    if (!current()) return
    const ok = await sharing(account, current).copyText(text)
    if (current()) setNote(ok ? 'Copied' : 'Select the text and copy it by hand.')
  }
  return (
    <Stack gap="xs" look="wrap-anywhere">
      <span className="text-sm font-medium">{label}</span>
      <Covered what="address" as="code" look="select-all whitespace-pre-wrap text-sm">
        {text}
      </Covered>
      <Row gap="sm" wrap>
        <Button onClick={() => void copy()}>Copy {label}</Button>
        {note && <span role="status">{note}</span>}
      </Row>
    </Stack>
  )
}

export function SaveSecret({ secret, done }: { secret: Secret<string>; done(): void }) {
  const account = useAccount()
  const current = useConfirmation()
  const [shown, setShown] = useState(false)
  const [warning, setWarning] = useState(false)
  const [line, setLine] = useState('')
  const copy = async () => {
    if (!current()) return
    const ok = await sharing(account, current).copyText(secret.reveal(TO_SCREEN))
    if (current()) setLine(ok ? 'Copied' : 'Show the secret and copy it by hand.')
  }
  return (
    <Dialog title="Save the client secret" layer="confirm" onClose={() => setWarning(true)}>
      <Stack gap="md">
        <p>This is the only time you can see the secret. Store it on your service’s server.</p>
        {shown && (
          <Covered as="code" what="secret" look="select-all break-all">
            {secret.reveal(TO_SCREEN)}
          </Covered>
        )}
        <Row gap="sm" wrap>
          <Button onClick={() => setShown(!shown)}>{shown ? 'Hide secret' : 'Show secret'}</Button>
          <Button onClick={() => void copy()}>Copy secret</Button>
        </Row>
        {line && <p role="status">{line}</p>}
        {warning && <p role="alert">If you lose the secret, you’ll need to issue a replacement.</p>}
        <Button variant="filled" place="self-start" onClick={done}>
          Done
        </Button>
      </Stack>
    </Dialog>
  )
}

export type CredentialAction =
  { kind: 'issue' } | { kind: 'revoke'; key: string } | { kind: 'restore'; key: number }
export function ConfirmSecret({
  id,
  action,
  close,
  refresh,
}: {
  id: string
  action: CredentialAction
  close(): void
  refresh(): void
}) {
  const account = useAccount()
  const current = useConfirmation()
  const [secret, save] = useState<Secret<string> | null>(null)
  const [busy, setBusy] = useState(false)
  const confirm = async (reauth: ReAuthBody) => {
    if (!current() || busy) return
    setBusy(true)
    try {
      const body = { reauth }
      let issued: string | undefined
      if (action.kind === 'issue') {
        issued = (
          await sendTo(account, ask.call(ops.issue_application_secret, { path: { id }, body }))
        ).secret
      } else if (action.kind === 'restore') {
        issued = (
          await sendTo(
            account,
            ask.call(ops.restore_application, { path: { id, key: action.key }, body })
          )
        ).replacement?.secret
      } else {
        await sendTo(
          account,
          ask.call(ops.revoke_application_secret, { path: { id, key: action.key }, body })
        )
      }
      if (!current()) return
      refresh()
      if (issued) save(Secret.of(issued))
      else close()
    } finally {
      if (current()) setBusy(false)
    }
  }
  if (secret) return <SaveSecret secret={secret} done={close} />
  return (
    <Dialog
      title={action.kind === 'revoke' ? 'Revoke client secret' : 'Issue client secret'}
      layer="confirm"
      onClose={() => {
        if (!busy) close()
      }}
    >
      <Stack gap="md">
        <p>
          {action.kind === 'revoke'
            ? 'Clients that use this secret will need another one.'
            : 'The new secret is shown only once.'}
        </p>
        <SignInLinks>
          {(links, list) => (
            <>
              {list.notice}
              <ReAuthPrompt
                purpose="application_secret"
                context={id}
                links={links ?? []}
                onBody={confirm}
              />
            </>
          )}
        </SignInLinks>
      </Stack>
    </Dialog>
  )
}
