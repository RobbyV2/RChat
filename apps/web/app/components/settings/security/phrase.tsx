'use client'
import { SecurityGroup } from './group'
import { useState } from 'react'
import type { LinkedProvider } from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { useAccount } from '../../../lib/client/react'
import { PhraseSettings } from '../../backup_phrase/phrase_settings'
import { ReAuthPrompt } from '../../backup_phrase/reauth_prompt'
import { Button } from '../../controls'
import { Stack, Row } from '../../layout'
import { Loaded, useAccountSource } from '../../loaded'
import { useConfirmation } from '../../sso/use_confirmation'
import { Dialog } from '../../ui'

export function BackupPhrase({ links }: { links: LinkedProvider[] }) {
  const account = useAccount()
  const current = useConfirmation()
  const [load, source] = useAccountSource(() => ask.call(ops.recovery_status, {}), [])
  const [removing, setRemoving] = useState(false)
  const refresh = () => {
    source.refresh()
    void account.store.getState().checkSession()
  }
  return (
    <SecurityGroup title="Backup phrase">
      <Loaded load={load} what="backup phrase status">
        {status => (
          <>
            <p className="text-sm text-on-surface-variant">
              {status.set
                ? status.set_at
                  ? 'Saved on ' + new Date(status.set_at * 1000).toLocaleDateString()
                  : 'Saved'
                : 'Save a phrase to recover your account if you lose your password.'}
            </p>
            <Row gap="sm" wrap>
              <PhraseSettings
                links={links}
                label={status.set ? 'Change backup phrase' : 'Set up backup phrase'}
                onSaved={refresh}
              />
              {status.set && (
                <Button onClick={() => setRemoving(true)}>Remove backup phrase</Button>
              )}
            </Row>
          </>
        )}
      </Loaded>
      {removing && (
        <Dialog title="Remove backup phrase?" layer="confirm" onClose={() => setRemoving(false)}>
          <Stack gap="md">
            <p>
              This phrase will no longer recover your account. Keep it if you used it to back up
              encryption keys.
            </p>
            <ReAuthPrompt
              purpose="remove"
              links={links}
              onBody={async reauth => {
                await sendTo(account, ask.call(ops.remove_phrase, { body: { reauth } }))
                if (current()) {
                  setRemoving(false)
                  refresh()
                }
              }}
            />
          </Stack>
        </Dialog>
      )}
    </SecurityGroup>
  )
}
