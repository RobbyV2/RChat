'use client'

import { X, type LucideIcon } from 'lucide-react'
import {
  createContext,
  useContext,
  useId,
  useLayoutEffect,
  useState,
  useSyncExternalStore,
  type ReactNode,
  type Ref,
} from 'react'
import {
  BANNERS_SHOWN,
  bannerBook,
  bannerCount,
  type BannerBook,
  type BannerTone,
} from '../lib/banners'
import { longPress } from './context_menu'
import type { Label } from '../lib/label'
import { IconButton, LinkButton } from './controls'
import { Row, Surface } from './layout'

const TONE = {
  neutral: { tone: 'secondary', look: '' },
  notice: { tone: 'plain', look: 'bg-tertiary-container text-on-tertiary-container' },
  danger: { tone: 'error', look: '' },
  inverse: { tone: 'plain', look: 'banner-toast bg-inverse-surface text-inverse-on-surface' },
} as const satisfies Record<BannerTone, { tone: 'secondary' | 'error' | 'plain'; look: string }>

const Stack = createContext<BannerBook | null>(null)

const NO_STACK = () => () => {}
const NONE = () => 0

// One line about the app at the top of the screen: what it says, at most two actions, and a way
// to dismiss it. `actor` says which account or identity it is about. A banner in a stack counts
// toward what the stack shows at once.
export function Banner({
  tone,
  role = 'status',
  icon: Icon,
  actor,
  actions,
  dismiss,
  menu,
  data,
  ref,
  children,
}: {
  tone: BannerTone
  role?: 'status' | 'alert'
  icon?: LucideIcon
  actor?: ReactNode
  actions?: ReactNode
  dismiss?: { label: Label; run: () => void }
  // Its menu on right-click and long-press, when it is about something that has one.
  menu?: (x: number, y: number) => void
  data?: Record<`data-${string}`, string>
  ref?: Ref<HTMLElement>
  children: ReactNode
}) {
  const stack = useContext(Stack)
  const id = useId()
  const urgent = role === 'alert'
  useLayoutEffect(() => stack?.add(id, urgent), [stack, id, urgent])
  useSyncExternalStore(stack?.subscribe ?? NO_STACK, stack?.version ?? NONE, NONE)
  const { tone: surface, look } = TONE[tone]
  if (stack && !stack.shown(id)) return null
  return (
    <Surface
      {...data}
      {...(menu ? longPress(menu) : {})}
      ref={ref}
      data-banner=""
      role={role}
      pad="lg"
      inset="bar"
      tone={surface}
      radius="xl"
      elevation={2}
      text="sm"
      look={`pointer-events-auto max-w-full self-center text-center sm:w-max sm:max-w-screen-inset ${look}`}
    >
      <Row gap="md" lineGap="2xs" wrap justify="center">
        {actor}
        <Row as="span" gap="xs">
          {Icon && <Icon size={16} aria-hidden className="shrink-0" />}
          <span className="min-w-0 wrap-anywhere">{children}</span>
        </Row>
        {actions}
        {dismiss && <IconButton icon={X} label={dismiss.label} onClick={dismiss.run} size="xs" />}
      </Row>
    </Surface>
  )
}

// An action of a banner.
export function BannerAction({
  onClick,
  disabled,
  children,
}: {
  onClick: () => void
  disabled?: boolean
  children: ReactNode
}) {
  return (
    <LinkButton onClick={onClick} disabled={disabled} tone="inherit" underlined>
      {children}
    </LinkButton>
  )
}

// The banners at the top of the screen: the first two show, and the others behind a control that
// shows them all.
export function BannerStack({ children }: { children: ReactNode }) {
  const [stack] = useState(bannerBook)
  useSyncExternalStore(stack.subscribe, stack.version, NONE)
  const open = stack.open()
  const count = stack.count()
  const { more } = bannerCount(count, open)
  return (
    <Stack.Provider value={stack}>
      <div data-banners="" data-open={open || undefined}>
        {children}
        {(more > 0 || (open && count > BANNERS_SHOWN)) && (
          <Surface
            pad="sm"
            inset="chip"
            tone="high"
            radius="full"
            elevation={2}
            text="xs"
            look="pointer-events-auto self-center"
          >
            <LinkButton
              onClick={() => stack.setOpen(!open)}
              tone="inherit"
              aria-expanded={open}
              underlined
            >
              {open ? 'Show fewer' : `${more} more`}
            </LinkButton>
          </Surface>
        )}
      </div>
    </Stack.Provider>
  )
}
