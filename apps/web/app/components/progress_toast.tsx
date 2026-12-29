'use client'

import { X, type LucideIcon } from 'lucide-react'
import { useLayoutEffect, useState } from 'react'
import { notAName } from '../lib/names'
import { time } from '../lib/platform/time'
import { Button, IconButton } from './controls'
import { Row, Surface } from './layout'
import { ToastBar, useToastCard } from './toast_region'

// The task owns its lifetime. Dismissing its card only hides it until the next
// request to show progress. Highlight the request without taking keyboard focus.
export function ProgressToast({
  icon: Icon,
  label,
  detail,
  percent,
  highlight,
  dismiss,
  cancel,
  data,
}: {
  icon: LucideIcon
  label: string
  detail: string
  percent: number
  highlight: number
  dismiss(): void
  cancel?: { label: string; run(): void }
  data?: Record<`data-${string}`, string>
}) {
  const { card, frame, close } = useToastCard(dismiss)
  const [lit, setLit] = useState(false)
  useLayoutEffect(() => {
    if (!highlight) return
    card.current?.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
    setLit(true)
    return time().after(1500, () => setLit(false))
  }, [card, highlight])
  return (
    <Surface
      {...frame}
      {...data}
      data-progress-toast=""
      data-highlighted={lit ? '' : undefined}
      pad="md"
      inset="bar"
      tone="high"
      radius="lg"
      elevation={2}
      place="relative shrink-0"
      look="notification-card data-highlighted:ring-2 data-highlighted:ring-primary"
    >
      <Row gap="sm">
        <Icon aria-hidden size={18} className="shrink-0 text-primary" />
        <span className="min-w-0 flex-1 text-sm font-medium wrap-anywhere">{label}</span>
        <span aria-hidden className="text-sm font-semibold text-primary tabular-nums">
          {percent}%
        </span>
        <IconButton icon={X} size="sm" label="Dismiss" onClick={close} />
      </Row>
      <Row gap="sm" wrap lineGap="none">
        <span className="min-w-0 grow basis-32 text-xs wrap-anywhere text-on-surface-variant">
          {detail}
        </span>
        {cancel && (
          <Button
            label={notAName(cancel.label)}
            place="ml-auto"
            onClick={() => {
              close()
              cancel.run()
            }}
          >
            Cancel
          </Button>
        )}
      </Row>
      <ToastBar percent={percent} label={label} />
    </Surface>
  )
}
