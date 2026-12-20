'use client'

import { useState } from 'react'
import type { ApplicationDetail } from '../../../lib/api/gen'
import { apiOriginOf } from '../../../lib/asks'
import { useAccount } from '../../../lib/client/react'
import { TEST_REDIRECT, testSignIn, type Trial } from '../../../lib/identity/application_trial'
import { ownInstance } from '../../../lib/instances'
import { inShell } from '../../../lib/platform/desktop'
import { errorText } from '../../../lib/slices/ctx'
import { Button } from '../../controls'
import { Stack } from '../../layout'
import { useAction } from '../../loaded'
import { TestConsent } from '../../oauth/consent'
import { useConfirmation } from '../../sso/use_confirmation'
import { Dialog, FieldError } from '../../ui'

export function TrySignIn({
  detail,
  scopes,
  joins = [],
}: {
  detail: ApplicationDetail
  scopes?: string[]
  joins?: string[]
}) {
  const account = useAccount()
  const current = useConfirmation()
  const [test, start] = useState<Trial | null>(null)
  const [line, show] = useState('')
  const { busy, run, error } = useAction()
  const { application, settings } = detail
  if (
    application.role === 'viewer' ||
    application.paused ||
    !settings.grant_types?.includes('authorization_code')
  )
    return null
  if (!settings.redirect_uris?.includes(TEST_REDIRECT))
    return (
      <p className="text-sm">
        To test sign-in here, register <code>{TEST_REDIRECT}</code> under Sign-in.
      </p>
    )
  const issuer = apiOriginOf(account)
  if (inShell() || issuer !== ownInstance()?.origin)
    return <p className="text-sm">Open this application on its RChat website to test sign-in.</p>
  const publicClient = settings.client_type === 'public'
  if (settings.require_par && !publicClient)
    return (
      <p className="text-sm">
        Test this application from your service. The pushed request requires its client secret.
      </p>
    )
  const begin = () =>
    void run(
      async () => {
        show('')
        const trial = await testSignIn({
          clientId: application.id,
          issuer,
          scopes: scopes ?? settings.scopes ?? [],
          joinServers: joins,
          publicClient,
          requirePar: !!settings.require_par,
        })
        if (current()) start(trial)
      },
      { text: errorText }
    )
  const complete = async (address: string) => {
    if (!test || !current()) return
    try {
      const result = await test.complete(address)
      if (current()) show(result)
    } catch (error) {
      if (current()) show(errorText(error))
    } finally {
      if (current()) start(null)
    }
  }
  return (
    <Stack gap="sm">
      <p className="text-sm">
        Test with this account and the loopback address. Approving creates a real connection you can
        remove under Connected applications.
      </p>
      <Button place="self-start" disabled={busy || !!test} onClick={begin}>
        Try it
      </Button>
      <FieldError message={error} />
      {line && <p role="status">{line}</p>}
      {test && (
        <Dialog layer="confirm" title="Test sign-in" onClose={() => start(null)}>
          <TestConsent handle={test.handle} trial={{ clientId: test.clientId, complete }} />
        </Dialog>
      )}
    </Stack>
  )
}
