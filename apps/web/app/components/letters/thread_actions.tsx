'use client'

import { useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { SquareCheck, X } from 'lucide-react'
import { mailCommands, type MailCommands } from '../../lib/actions/mail_rows'
import { useAccount } from '../../lib/client/react'
import { labelWith } from '../../lib/names'
import { LIMITS } from '../../lib/inbox/program'
import { useRowSelection } from '../../lib/row_selection'
import { IconButton } from '../controls'
import { Row, Stack } from '../layout'
import { FilingTargets, useMailRows, type MailOperations } from '../mail_rows'
import { FieldError } from '../ui'

const labels = {
  read: 'Mark selected as read',
  pin: 'Pin selected',
  unpin: 'Unpin selected',
  mute: 'Mute selected',
  unmute: 'Unmute selected',
  archive: 'Archive selected',
  restore: 'Move selected to inbox',
  trash: 'Move selected to trash',
} as const

export type ThreadOp = keyof typeof labels
interface ThreadItem {
  cid: string
  folder?: string
  unread: boolean | number
  pinned?: boolean
  muted?: boolean
  request?: unknown
  left?: boolean
}
export type ThreadTools = ReturnType<typeof useMailRows>

interface Props {
  scope: string
  folder: string
  items: readonly ThreadItem[]
  actions: Partial<Record<ThreadOp, (cid: string) => Promise<unknown>>>
  changed(op: ThreadOp, cids: readonly string[]): void
  onBusy?(busy: boolean): void
  children(tools: ThreadTools): ReactNode
}

// Sent is a view across folders. Always file the underlying copy and never
// let a selection accept, decline or otherwise alter a pending request.
export function ThreadActions({ scope, folder, items, actions, changed, onBusy, children }: Props) {
  const session = useAccount().lifetime.sessionMark()
  const rows = new Map(
    items
      .filter(
        item => folder !== 'requests' && item.folder !== 'requests' && !item.request && !item.left
      )
      .map(item => [item.cid, item])
  )
  const picker = useRowSelection([...rows.keys()], LIMITS.selection, scope)
  const [failedIds, setFailedIds] = useState<readonly string[] | null>(null)
  const failed = failedIds?.length ?? 0
  if (failedIds?.some(id => !picker.keys.has(id)))
    setFailedIds(failedIds.filter(id => picker.keys.has(id)))
  const [updating, setUpdating] = useState(0)
  const busy = updating > 0
  const callbacks = useRef({ onBusy, changed })
  useLayoutEffect(() => {
    callbacks.current = { onBusy, changed }
  })
  const pending = useRef<AbortController | null>(null)
  useLayoutEffect(() => {
    setFailedIds(null)
    setUpdating(0)
    return () => {
      if (!pending.current) return
      pending.current.abort()
      pending.current = null
      callbacks.current.onBusy?.(false)
    }
  }, [scope, session])

  async function run(op: ThreadOp, ids: string[]) {
    const apply = actions[op]
    if (!apply || pending.current || session.aborted || !ids.length) return
    const job = new AbortController()
    pending.current = job
    callbacks.current.onBusy?.(true)
    setFailedIds(null)
    setUpdating(ids.length)
    const done: string[] = []
    const retry: string[] = []
    // These adapters mutate one local copy at a time. Refresh the list once
    // at the end, and retry only the copies the writer couldn't change.
    try {
      for (const id of ids) {
        if (job.signal.aborted || session.aborted) return
        try {
          await apply(id)
          done.push(id)
        } catch {
          retry.push(id)
        }
      }
      if (job.signal.aborted || session.aborted) return
      picker.replace(retry)
      setFailedIds(retry.length ? retry : null)
      callbacks.current.changed(op, done)
    } finally {
      if (pending.current === job) {
        pending.current = null
        setUpdating(0)
        callbacks.current.onBusy?.(false)
      }
    }
  }

  function operations(ids: readonly string[]): MailOperations {
    const commands: MailCommands = {}
    const folders: MailOperations['folders'] = []
    const selected = ids.map(id => rows.get(id)).filter(item => item !== undefined)
    const at = (item: ThreadItem) => item.folder ?? folder
    const file = (
      op: ThreadOp,
      matches: (item: ThreadItem) => boolean,
      dest?: string,
      label?: string
    ) => {
      if (!actions[op]) return
      const targets = selected.filter(matches).map(item => item.cid)
      if (!targets.length) return
      const drop = () => void run(op, targets)
      commands[op] = drop
      if (dest) folders.push({ id: dest, label, drop })
    }
    file('read', item => !!item.unread)
    const active = selected.filter(item => at(item) !== 'trash')
    const pin = active.some(item => !item.pinned)
    const mute = active.some(item => !item.muted)
    file(pin ? 'pin' : 'unpin', item => at(item) !== 'trash' && !!item.pinned !== pin)
    file(mute ? 'mute' : 'unmute', item => at(item) !== 'trash' && !!item.muted !== mute)
    file('restore', item => at(item) !== 'inbox', 'inbox', 'Inbox')
    file('archive', item => at(item) !== 'archive' && at(item) !== 'trash', 'archive', 'Archive')
    file('trash', item => at(item) !== 'trash', 'trash', 'Trash')
    return { commands, folders }
  }

  const tools = useMailRows(picker, operations, 'letter', scope, busy)
  const count = picker.keys.size
  const { commands } = tools.selected
  return (
    <Stack gap="2xs" place="min-w-0" onKeyDownCapture={tools.keyDown}>
      <FilingTargets group={tools.group} operations={tools.forRow} />
      {(count > 0 || busy) && (
        <Row
          gap="2xs"
          wrap
          role="group"
          aria-label="Selected letters"
          place="sticky top-0 z-raised"
          look="bg-surface"
        >
          <IconButton
            label={
              picker.all
                ? 'Deselect all'
                : picker.ids.length > picker.limit
                  ? labelWith`Select first ${picker.limit}`
                  : 'Select shown'
            }
            size="sm"
            icon={SquareCheck}
            disabled={busy}
            onClick={picker.selectShown}
          />
          <span role="status" className="text-sm tabular-nums">
            {busy ? `Updating ${updating}…` : `${count} selected`}
          </span>
          {(Object.keys(labels) as ThreadOp[]).map(
            op =>
              commands[op] && (
                <IconButton
                  key={op}
                  size="sm"
                  icon={mailCommands[op][1]}
                  label={labels[op]}
                  disabled={busy}
                  onClick={commands[op]}
                />
              )
          )}
          <IconButton
            size="sm"
            label="Clear selection"
            icon={X}
            disabled={busy}
            onClick={picker.close}
          />
        </Row>
      )}
      {!!failed && (
        <FieldError
          message={
            failed === 1
              ? '1 letter could not be updated. Try again.'
              : `${failed} letters could not be updated. Try again.`
          }
        />
      )}
      {children(tools)}
    </Stack>
  )
}
