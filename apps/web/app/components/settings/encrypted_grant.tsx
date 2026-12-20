'use client'

import { useState } from 'react'
import type { ApplicationDevice, ConnectedApplication } from '../../lib/api/gen'
import { useAccount } from '../../lib/client/react'
import {
  approveApplication,
  reviewApplication,
  updateApplication,
} from '../../lib/e2ee/applications'
import { chatSelection, reviewMatches } from '../../lib/identity/encrypted_access'
import { errorText } from '../../lib/slices/ctx'
import { Button } from '../controls'
import { Stack, Row } from '../layout'
import { Loaded, useAccountWork, useAction } from '../loaded'
import { EncryptedAccessPicker, useApplicationChoices } from '../oauth/encrypted_access'
import { useConfirmation } from '../sso/use_confirmation'
import { Dialog, FieldError, Masked } from '../ui'

type Props = { grant: ConnectedApplication; close(): void; refresh(): void }

function Review({
  grant,
  review,
  close,
  refresh,
  action,
}: Props & { review: ApplicationDevice; action: ReturnType<typeof useAction> }) {
  const account = useAccount()
  const current = useConfirmation()
  const choices = useApplicationChoices(true)
  const editing = !!review.chat_list
  const [selected, change] = useState(
    () => review.chat_list?.list.groups.map(chat => chat.group_id) ?? []
  )
  const selection = chatSelection(choices, selected, editing)
  const remove = editing && !selected.length
  const { run, error, busy } = action
  const save = () =>
    void run(
      async () => {
        if (!current() || selection.kind !== 'ready' || !reviewMatches(grant, review)) return
        if (editing) await updateApplication(account, grant.id, review, selection.groups)
        else
          await approveApplication(
            account,
            grant.id,
            review.application,
            review.keys,
            selection.groups
          )
        if (current()) {
          refresh()
          close()
        }
      },
      { text: errorText }
    )

  return (
    <Stack gap="md">
      <Stack as="fieldset" gap="sm" disabled={busy}>
        <EncryptedAccessPicker
          choices={choices}
          selected={selected}
          change={change}
          editing={editing}
          send={review.send}
        />
      </Stack>
      {error && <FieldError message={error} />}
      <Row gap="sm" wrap justify="end">
        <Button onClick={close} disabled={busy}>
          Cancel
        </Button>
        <Button
          variant={remove ? 'danger' : 'filled'}
          disabled={busy || selection.kind !== 'ready'}
          onClick={save}
        >
          {remove ? 'Remove encrypted access' : editing ? 'Save changes' : 'Allow selected chats'}
        </Button>
      </Row>
    </Stack>
  )
}

export function EncryptedGrantDialog({ grant, close, refresh }: Props) {
  const action = useAction()
  const [load] = useAccountWork(account => reviewApplication(account, grant.id), [grant.id])
  return (
    <Dialog
      title={grant.e2ee_device_id ? 'Change encrypted access' : 'Review encrypted access'}
      layer="confirm"
      onClose={() => {
        if (!action.busy) close()
      }}
    >
      <Stack gap="md">
        <strong className="break-words">
          <Masked text={grant.application.name} />
        </strong>
        <Loaded load={load} what="encrypted access">
          {review =>
            reviewMatches(grant, review) ? (
              <Review
                grant={grant}
                review={review}
                close={close}
                refresh={refresh}
                action={action}
              />
            ) : (
              <FieldError message="This application changed. Reopen Connected applications to review it." />
            )
          }
        </Loaded>
      </Stack>
    </Dialog>
  )
}
