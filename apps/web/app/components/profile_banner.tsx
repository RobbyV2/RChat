import type { ReactNode } from 'react'

const HEIGHT = { xs: 'h-8', sm: 'h-10', md: 'h-14', lg: 'h-16', xl: 'h-24' } as const

// The strip of someone's banner color over their profile, a card, a preview or a member's row.
export function ProfileBanner({
  background,
  size,
  rounded = false,
  profile = false,
  data,
  children,
}: {
  background: string | null | undefined
  size: keyof typeof HEIGHT
  rounded?: boolean
  profile?: boolean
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
      {profile && (
        <svg
          viewBox="0 0 400 96"
          preserveAspectRatio="xMaxYMid slice"
          fill="none"
          stroke="currentColor"
          className={`pointer-events-none absolute inset-0 size-full text-surface-container-high opacity-25 forced-colors:hidden${rounded ? ' rounded-lg' : ''}`}
        >
          <path d="M84 98C210 98 189 14 285 14S366 84 446 84" />
          <path d="M156 108C242 108 223 35 294 35S362 96 448 96" />
          <path d="M210 118C255 118 263 55 308 55S382 120 438 120" />
          <circle cx="334" cy="18" r="35" />
        </svg>
      )}
      {children}
    </div>
  )
}
