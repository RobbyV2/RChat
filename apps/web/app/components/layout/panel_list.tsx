import type { ReactNode, Ref } from 'react'
import type { LucideIcon } from 'lucide-react'
import { Inset, Stack } from './index'

// Sidebar rows already carry their side margins. Keep their highlights clear of
// the banner and the call dock, even when the first optional action is absent.
export function SidebarRows({ children }: { children: ReactNode }) {
  return (
    <Inset pad="sm" inset="ends" gap="sm" place="min-h-0 flex-1" look="safe-end">
      {children}
    </Inset>
  )
}

// Put the row gutter on the list itself. Its empty state, loading notice and
// siblings should never have to compensate for a padded scrolling container.
export function PanelRows({
  label,
  children,
  divided,
  contained,
  ref,
}: {
  label: string
  children: ReactNode
  divided?: boolean
  contained?: boolean
  ref?: Ref<HTMLElement>
}) {
  return (
    <Inset pad={contained ? 'none' : 'xs'}>
      <Stack
        as="ul"
        ref={ref}
        aria-label={label}
        gap={divided ? 'none' : '2xs'}
        divided={divided}
        look="@container"
      >
        {children}
      </Stack>
    </Inset>
  )
}

// A list's empty state replaces its rows, including their gutter. Inside an
// already padded card or dialog, the surrounding content owns the inset.
export function EmptyState({
  icon: Icon,
  title,
  children,
  actions,
  contained = false,
  ref,
  ...markers
}: {
  icon?: LucideIcon
  title?: string
  children: ReactNode
  actions?: ReactNode
  contained?: boolean
  ref?: Ref<HTMLElement>
  [marker: `data-${string}`]: string | boolean
}) {
  return (
    <Inset
      ref={ref}
      {...markers}
      data-empty-state=""
      pad={contained ? 'none' : 'lg'}
      gap="sm"
      align="center"
      place="min-w-0 shrink-0"
      look="text-center wrap-anywhere"
    >
      {Icon && <Icon size={24} aria-hidden className="shrink-0 text-on-surface-variant" />}
      <Stack role="status" gap="2xs" place="w-full">
        {title && <p className="font-medium">{title}</p>}
        <p className="text-sm text-on-surface-variant">{children}</p>
      </Stack>
      {actions}
    </Inset>
  )
}
