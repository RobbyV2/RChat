import type { ReactNode } from 'react'
import { Row, Stack } from '../layout'

// Keep the sender or server with its details. Move the actions together before
// they take the space needed to tell requests apart.
export function RequestLine({
  leading,
  children,
  actions,
}: {
  leading: ReactNode
  children: ReactNode
  actions: ReactNode
}) {
  return (
    <Row gap="md" lineGap="2xs" wrap>
      <Row gap="md" place="grow basis-52">
        {leading}
        <Stack gap="3xs" place="flex-1" look="wrap-anywhere">
          {children}
        </Stack>
      </Row>
      <Row gap="2xs" align="stretch" justify="end" wrap place="ml-auto">
        {actions}
      </Row>
    </Row>
  )
}
