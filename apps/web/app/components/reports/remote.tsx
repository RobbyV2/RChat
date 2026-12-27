'use client'

import { useCallback, useState } from 'react'
import type { Target } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { receiptLine } from '../../lib/fed/reports'
import type { LetterNode } from '../../lib/letters/types'
import { instanceAddress } from '../../lib/names'
import { formatQualified, parseQualified } from '../../lib/qualified'
import { errorText } from '../../lib/store'
import { Button } from '../controls'
import { useForwardOptions } from './forwarding'
import { Stack } from '../layout'
import { Loaded, useAccountSource } from '../loaded'
import { Name } from '../name'
import { ReportForm } from '../report_dialog'

export function ReportReceipt({ id }: { id: number }) {
  const [load, source] = useAccountSource(
    signal => ask.call(ops.report_receipt, { path: { id }, signal }),
    [id]
  )
  return (
    <Loaded load={load} what="your forwarding receipt">
      {receipt => (
        <Stack gap="xs">
          <span role="status">{receiptLine(receipt.state)}</span>
          <span className="text-xs wrap-anywhere text-on-surface-variant">
            <Name of={instanceAddress(receipt.host)} /> · Reference {receipt.reference}
          </span>
          {receipt.state === 'queued' && (
            <Button place="self-start" onClick={source.refresh}>
              Check delivery
            </Button>
          )}
        </Stack>
      )}
    </Loaded>
  )
}

function ReportAction({ host, target, node }: { host: string; target: Target; node?: LetterNode }) {
  const account = useAccount()
  const [open, setOpen] = useState(false)
  const [receipt, setReceipt] = useState<number | null>(null)
  const allowed = useStore(s => !!s.me && !s.guest && s.settings.instance_reports)
  const options = useForwardOptions(open ? host : null, node)
  const forms = useCallback(() => sendTo(account, ask.call(ops.get_forms, {})), [account])
  if (!allowed) return null
  const close = () => {
    options.reset()
    setOpen(false)
  }
  return (
    <>
      <Button size="sm" place="self-start" onClick={() => setOpen(true)}>
        {node ? 'Report message' : 'Report profile'}
      </Button>
      {receipt !== null && <ReportReceipt id={receipt} />}
      {open && (
        <ReportForm
          title={node ? 'Report message' : 'Report profile'}
          kind={node ? 'message' : 'member'}
          forms={forms}
          context={false}
          notice="This report goes to your instance moderators."
          forwarding={options.fields}
          onClose={close}
          submit={async (reason, note) => {
            try {
              const created = await sendTo(
                account,
                ask.call(ops.create_report, {
                  body: {
                    to: 'instance',
                    target,
                    reason,
                    note: note.trim() || null,
                    ...options.selected,
                  },
                })
              )
              if (options.selected) setReceipt(created.id)
              return { ok: true, line: 'Report sent to your instance moderators.' }
            } catch (e) {
              return { ok: false, error: errorText(e) }
            }
          }}
          onSent={line => {
            account.store.getState().showToast(line)
            close()
          }}
        />
      )}
    </>
  )
}

export function RemoteReport({ username, host }: { username: string; host: string }) {
  const subject = formatQualified(username, host)
  return <ReportAction key={subject} host={host} target={{ kind: 'account', username: subject }} />
}

export function LetterReport({ cid, node }: { cid: string; node: LetterNode }) {
  const { host } = parseQualified(node.author)
  if (!host || node.via === 'author' || node.opened !== undefined) return null
  return (
    <ReportAction
      key={node.id}
      host={host}
      target={{ kind: 'letter', cid, message: node.id }}
      node={node}
    />
  )
}
