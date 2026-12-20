'use client'

import { useCallback, useState } from 'react'
import type { ApplicationCard } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { SENT, type Sent } from '../../lib/place/reports'
import { errorText } from '../../lib/slices/ctx'
import { Button } from '../controls'
import { ReportForm } from '../report_dialog'
import { useConfirmation } from '../sso/use_confirmation'
import { Masked } from '../ui'

// The site supplies the same abuse reasons as for server reports. The client
// identifier is its own target and never reaches a server moderation queue.
export function ReportApplication({ application }: { application: ApplicationCard }) {
  const account = useAccount()
  const current = useConfirmation()
  const enabled = useStore(s => !!s.me && !s.guest && s.settings.instance_reports)
  const [open, setOpen] = useState(false)
  const forms = useCallback(() => sendTo(account, ask.call(ops.get_forms, {})), [account])
  if (!enabled) return null
  async function submit(reason: string, note: string): Promise<Sent> {
    if (!current()) return { ok: false, error: 'Sign in again before reporting this application.' }
    try {
      await sendTo(
        account,
        ask.call(ops.create_report, {
          body: {
            to: 'instance',
            target: { kind: 'application', application: application.id },
            reason,
            ...(note.trim() ? { note: note.trim() } : {}),
          },
        })
      )
      return { ok: true, line: SENT }
    } catch (e) {
      return { ok: false, error: errorText(e) }
    }
  }
  return (
    <>
      <Button size="sm" onClick={() => setOpen(true)}>
        Report this application
      </Button>
      {open && (
        <ReportForm
          title="Report this application"
          layer="confirm"
          kind="server"
          forms={forms}
          notice={
            <>
              Site moderators will see your report about <Masked text={application.name} />.
            </>
          }
          context={false}
          submit={submit}
          onSent={line => {
            if (current()) {
              setOpen(false)
              account.store.getState().showToast(line)
            }
          }}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  )
}
