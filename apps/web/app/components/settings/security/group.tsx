import type { ReactNode } from 'react'
import { Stack } from '../../layout'

export function SecurityGroup({
  title,
  children,
  ...data
}: {
  title: string
  children: ReactNode
  [key: `data-${string}`]: string | boolean
}) {
  return (
    <Stack as="section" gap="sm" {...data}>
      <h3 className="text-sm font-medium text-on-surface">{title}</h3>
      {children}
    </Stack>
  )
}
