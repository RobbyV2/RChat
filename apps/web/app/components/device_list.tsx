'use client'
import type { ReactNode } from 'react'
import { longPress } from './context_menu'
import { Row, Stack, Surface } from './layout'

// One device in a list of an account's devices: its name, whether it is this one, a line of
// facts, an optional state mark and the button at its end. `menu` opens its actions by
// right-click and long-press.
export interface DeviceRowView {
  key: string
  label: ReactNode
  mine: boolean
  meta: ReactNode
  mark?: string
  menu?: (x: number, y: number) => void
  action?: ReactNode
  data?: { [k: `data-${string}`]: string }
}

// The devices of an account, as P2P identities and encryption list them.
export function DeviceRows({ rows }: { rows: readonly DeviceRowView[] }) {
  return (
    <Stack as="ul" gap="2xs">
      {rows.map(d => (
        <Surface
          as="li"
          key={d.key}
          {...(d.menu ? longPress(d.menu) : {})}
          {...d.data}
          pad="md"
          tone="base"
          radius="lg"
        >
          <Row gap="sm" wrap>
            <div className="min-w-0 flex-1">
              <Row as="p" gap="sm" align="baseline">
                <span className="truncate text-sm">{d.label}</span>
                {d.mine && (
                  <span className="shrink-0 text-xs text-on-surface-variant">This device</span>
                )}
                {d.mark && (
                  <span className="shrink-0 text-xs text-on-surface-variant">{d.mark}</span>
                )}
              </Row>
              <p className="font-mono text-2xs text-on-surface-variant">{d.meta}</p>
            </div>
            {d.action}
          </Row>
        </Surface>
      ))}
    </Stack>
  )
}
