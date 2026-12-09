import type { ReactNode } from 'react'

const HEIGHT = { xs: 'h-8', sm: 'h-10', md: 'h-14', lg: 'h-16', xl: 'h-24' } as const

// The strip of someone's banner color over their profile, a card, a preview or a member's row.
export function ProfileBanner({
  background,
  size,
  rounded = false,
  data,
  children,
}: {
  background: string | null | undefined
  size: keyof typeof HEIGHT
  rounded?: boolean
  data?: Record<`data-${string}`, string>
  children?: ReactNode
}) {
  return (
    <div
      aria-hidden
      {...data}
      style={{ background: background ?? undefined }}
      className={`relative shrink-0 ${HEIGHT[size]}${rounded ? ' rounded-lg' : ''}`}
    >
      {children}
    </div>
  )
}
