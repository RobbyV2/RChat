'use client'

import { Check, CircleAlert, X } from 'lucide-react'
import { useEffect, useMemo } from 'react'
import { useStore } from 'zustand'
import type { ActionToast } from '../lib/client/action_toasts'
import { client } from '../lib/client/client'
import { time } from '../lib/platform/time'
import { toastCountdown } from '../lib/toast_timer'
import { ActionFeedback } from './action_feedback'
import { Surface } from './layout'
import { Button, IconButton } from './controls'
import { ToastRegion, useToastCard, useToastReader } from './toast_region'
import { Tooltip } from './tooltip'

function Toast({ item }: { item: ActionToast }) {
  const failed = item.kind === 'fail'
  const { paused } = useToastReader()
  const { close, frame } = useToastCard(() => client.toasts.dismiss(item.id))
  const run = useMemo(
    () =>
      toastCountdown(time(), item.feedback?.undo ? 10_000 : failed ? 8000 : 4000, () =>
        client.toasts.dismiss(item.id)
      ),
    [failed, item.id, item.feedback]
  )
  useEffect(() => {
    if (!paused && !item.feedback?.cancel) return run()
  }, [paused, run, item.feedback])
  if (item.feedback)
    return (
      <Surface {...frame} row gap="sm" pad="md" elevation={2}>
        <ActionFeedback feedback={item.feedback} dismiss={close} />
        <IconButton label="Dismiss" icon={X} onClick={close} />
      </Surface>
    )
  return (
    <div {...frame} role={failed ? 'alert' : 'status'} aria-atomic="true">
      <Tooltip content="Dismiss">
        <Button
          variant={failed ? 'filled-danger' : 'inverse'}
          icon={failed ? CircleAlert : Check}
          raised
          onClick={close}
        >
          <span dir="auto" className="min-w-0 text-start wrap-anywhere">
            {item.text}
          </span>
          <X size={14} aria-hidden className="shrink-0" />
        </Button>
      </Tooltip>
    </div>
  )
}

export function ActionToasts() {
  const items = useStore(client.toasts.store)
  if (!items.length) return null
  return (
    <ToastRegion kind="actions">
      {items.map(item => (
        <Toast key={item.id} item={item} />
      ))}
    </ToastRegion>
  )
}
