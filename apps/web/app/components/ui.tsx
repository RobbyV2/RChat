'use client'

import {
  createContext,
  Fragment,
  useCallback,
  useContext,
  useEffect,
  useEffectEvent,
  useId,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type HTMLAttributes,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type Ref,
  type RefObject,
  type SyntheticEvent,
} from 'react'
import { X, type LucideIcon } from 'lucide-react'
import { client } from '../lib/client/client'
import { useAccount } from '../lib/client/react'
import type { AccountSession } from '../lib/client/session'
import type { RChatState } from '../lib/store_types'
import { layerCovered, type EscapeLayer } from '../lib/escape_layers'
import { dialogLayout, type DialogChrome, type DialogSize } from '../lib/dialog_size'
import { FUNCTIONAL } from '../lib/motion/functional'
import { placeAnchored, SHEET_QUERY, watchFloating, type Placed, type Point } from '../lib/floating'
import { plays, playsBehind, still } from '../lib/motion/play'
import type { DrawerSide } from '../lib/drawer_drag'
import { watchSheetDrag } from '../lib/sheet_drag'
import type { PlaySlot } from '../lib/motion/slots'
import { useSlotBlurs, useSlotPlays } from '../lib/motion/use_motion'
import { maskOutsideCode, maskRuns } from '../lib/profanity'
import { useMask, useStore } from '../lib/store'
import { useChat } from '../lib/place/use_chat'
import { useLive } from '../lib/place/react'
import { REVEAL_EVENT } from '../lib/masked_reveal'
import { ThemeToggle } from './status_clock'
import { Button, Chip, IconButton } from './controls'
import { Row, Stack } from './layout'
import type { ChoiceProps } from '../lib/choice_keys'
import { useRadioKeys } from './choice_keys'
import {
  keepTabInside,
  layerAbove,
  markLayer,
  markTopDialog,
  restoreLayerFocus,
  topDialogOpen,
} from '../lib/layer_focus'
import { useLayerFocus } from './layer_focus'
import { createPortal } from 'react-dom'
import type { Align, Side } from '../lib/autocomplete'
import { COARSE_QUERY, useMedia } from '../lib/use_media'
import { fieldLook, sectionHeadingLook } from '../lib/controls'
import { type Said } from '../lib/names'

export const fieldCls = fieldLook
// A small field or select beside others on a toolbar line (a search filter).
export const smallFieldCls =
  'app-field rounded-lg edge-outline px-2 py-1 text-base outline-none focus-visible:edge-primary md:text-xs'
// The field a name is edited in where it stands (a channel in the sidebar).
export const renameFieldCls =
  'rounded-lg border border-primary bg-transparent px-2 py-1.5 text-base outline-none md:text-sm'
// A text field inside a box that draws the field (a search box, a composer): no border or sides of
// its own.
export const bareFieldCls =
  'min-w-0 flex-1 bg-transparent py-1.5 text-base outline-none placeholder:text-on-surface-variant md:text-sm'
// A value set off inside a line of text (a time, a code): it breaks across lines with the text.
export const inlineChipCls =
  'rounded box-decoration-clone bg-surface-container-high px-1 py-0.5 text-on-surface'
export const sectionCls = sectionHeadingLook

// One choice of a few, as chips. Arrow keys move focus without committing a change until
// Enter or Space, unless selecting an option is a local preview (`automatic`).
export function Chips<T extends string | number | null>({
  label,
  value,
  options,
  onChange,
  disabled = false,
  automatic = false,
  heading = false,
  compact = false,
  describedBy,
}: ChoiceProps<T> & {
  disabled?: boolean
  automatic?: boolean
  heading?: boolean
  compact?: boolean
  describedBy?: string
}) {
  const keys = useRadioKeys(options, value, automatic)
  const group = (
    <Row
      role="radiogroup"
      aria-label={label}
      aria-describedby={describedBy}
      gap={compact ? 'xs' : 'sm'}
      wrap
      {...keys.group}
    >
      {options.map((o, i) => (
        <Chip
          key={`${typeof o.value}:${o.value}`}
          as="radio"
          on={value === o.value}
          disabled={disabled || o.disabled}
          {...keys.item(i)}
          onClick={() => onChange(o.value)}
        >
          {o.label}
        </Chip>
      ))}
    </Row>
  )
  return heading ? (
    <Stack gap="sm">
      <p className="text-sm font-medium text-on-surface">{label}</p>
      {group}
    </Stack>
  ) : (
    group
  )
}

// A small muted line under a setting or a list.
export function Note({ children }: { children: ReactNode }) {
  return <p className="text-xs text-on-surface-variant">{children}</p>
}

// The buttons that end a dialog: Cancel, then what confirms it (`children`). While the dialog's
// work runs, Cancel stops it where it can be stopped (`onStop`) and waits otherwise. `focus`
// starts the keyboard on Cancel, for a dialog whose other answer is not the safe one.
export function DialogActions({
  onCancel,
  onStop,
  busy = false,
  size = 'sm',
  wrap = true,
  focus = false,
  children,
}: {
  onCancel: () => void
  onStop?: () => void
  busy?: boolean
  size?: 'sm' | 'md'
  wrap?: boolean
  focus?: boolean
  children: ReactNode
}) {
  return (
    <Row gap="sm" lineGap="2xs" justify="end" wrap={wrap} look="vt-wide">
      <Button
        size={size}
        autoFocus={focus}
        onClick={busy && onStop ? onStop : onCancel}
        disabled={busy && !onStop}
      >
        Cancel
      </Button>
      {children}
    </Row>
  )
}

// What a dialog shows once its work is done: the line that says so and the button that closes.
export function DialogDone({ children, onClose }: { children: ReactNode; onClose: () => void }) {
  return (
    <>
      <p role="status" className="text-sm text-on-surface">
        {children}
      </p>
      <Row gap="sm" justify="end">
        <Button onClick={onClose}>Done</Button>
      </Row>
    </>
  )
}

export function FieldError({ message, id }: { message: string | null; id?: string }) {
  if (!message) return null
  return (
    <p id={id} role="alert" className="pt-1.5 text-xs text-error">
      {message}
    </p>
  )
}

// Each handler sees the store as it was at keydown. So a handler that runs after another closed
// its layer still knows that the layer was covered.
const pressed = new WeakMap<Event, { owner: AccountSession; state: RChatState }>()

const covered = (layer: EscapeLayer, e: Event, account: AccountSession) => {
  let snapshot = pressed.get(e)
  if (!snapshot) {
    const owner = client.overlayOwner() ?? account
    snapshot = { owner, state: owner.store.getState() }
    pressed.set(e, snapshot)
  }
  return (
    snapshot.owner !== account ||
    layerCovered(
      layer,
      snapshot.state,
      () => document.querySelector('[aria-modal="true"]') !== null
    )
  )
}

export function useEscape(onEscape: (e: KeyboardEvent) => void, layer: EscapeLayer = 'dialog') {
  const account = useAccount()
  const ref = useRef(onEscape)
  useEffect(() => {
    ref.current = onEscape
  })
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (
        e.key === 'Escape' &&
        !e.isComposing &&
        !e.defaultPrevented &&
        !topDialogOpen() &&
        !covered(layer, e, account)
      )
        ref.current(e)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [layer, account])
}

export function useBackdrop(onClose: () => void) {
  const press = useRef<{ id: number; x: number; y: number; released: boolean } | null>(null)
  const outside = (e: React.MouseEvent) => {
    if (e.target !== e.currentTarget || e.button !== 0 || e.defaultPrevented) return false
    // Native dialog backdrops retarget pointer events to the dialog itself.
    if (!(e.currentTarget instanceof HTMLDialogElement)) return true
    const box = e.currentTarget.getBoundingClientRect()
    return (
      e.clientX < box.left ||
      e.clientX >= box.right ||
      e.clientY < box.top ||
      e.clientY >= box.bottom
    )
  }
  const cancel = () => {
    press.current = null
  }
  return {
    onPointerDown: (e: React.PointerEvent) => {
      press.current =
        e.isPrimary && outside(e)
          ? { id: e.pointerId, x: e.clientX, y: e.clientY, released: false }
          : null
    },
    onPointerMove: (e: React.PointerEvent) => {
      const start = press.current
      if (
        start &&
        !start.released &&
        start.id === e.pointerId &&
        Math.hypot(e.clientX - start.x, e.clientY - start.y) > 10
      )
        cancel()
    },
    onPointerUp: (e: React.PointerEvent) => {
      const start = press.current
      if (
        !start ||
        start.id !== e.pointerId ||
        !outside(e) ||
        Math.hypot(e.clientX - start.x, e.clientY - start.y) > 10
      )
        return cancel()
      start.released = true
    },
    onPointerCancel: cancel,
    onClick: (e: React.MouseEvent) => {
      const hit = press.current?.released && outside(e)
      cancel()
      if (hit) {
        e.stopPropagation()
        onClose()
      }
    },
  }
}

export function Sentinel({
  onVisible,
  onHidden,
}: {
  onVisible: () => void
  onHidden?: () => void
}) {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const el = ref.current
    if (!el) return
    const observer = new IntersectionObserver(entries => {
      if (entries.some(e => e.isIntersecting)) onVisible()
      if (!entries[entries.length - 1]?.isIntersecting) onHidden?.()
    })
    observer.observe(el)
    return () => observer.disconnect()
  }, [onVisible, onHidden])
  return <div ref={ref} className="h-px" />
}

export function CloseButton({
  onClick,
  compact = false,
}: {
  onClick: () => void
  compact?: boolean
}) {
  return <IconButton icon={X} label="Close" size={compact ? 'sm' : 'md'} onClick={onClick} />
}

export type OverlayLayer = 'popover' | 'page' | 'top' | 'palette'
export type Backdrop = 'dim' | 'clear' | 'none'
export type SheetHeight = 'fit' | 'list' | 'half' | 'tall'
export type SheetSurface = 'low' | 'base' | 'high'

const OVERLAY_Z: Record<OverlayLayer, string> = {
  popover: 'z-popover',
  page: 'z-page',
  top: 'z-top',
  palette: 'z-palette',
}

const SHEET_HEIGHT: Record<SheetHeight, string> = {
  fit: 'max-h-[85%]',
  list: 'min-h-[min(16rem,85%)] max-h-[85%]',
  half: 'h-[60%] min-h-[min(20rem,85%)]',
  tall: 'h-[85%]',
}

const SURFACE: Record<SheetSurface, string> = {
  low: 'bg-surface-container-low',
  base: 'bg-surface-container',
  high: 'bg-surface-container-high',
}

type DivAttrs = Omit<HTMLAttributes<HTMLDivElement>, 'className' | 'role'> & {
  [data: `data-${string}`]: string | number | undefined
}

// Marks the element it is rendered in as an open layer.
function LayerMark() {
  const ref = useRef<HTMLSpanElement>(null)
  useLayoutEffect(() => {
    const el = ref.current?.parentElement
    if (el) return markLayer(el)
  }, [])
  return <span ref={ref} hidden />
}

// What closes each anchored panel that is open now.
const panels = new Set<() => void>()

// Closes the menus and panels that hang from what is on screen, before the screen changes under
// them (a move by keyboard).
export const closePanels = () => {
  for (const close of [...panels]) close()
}

// A layer over the app's area (under the title bar and status bar, above the on-screen keyboard) on
// `layer`. A `dim` backdrop lays a scrim over it and a `clear` one only takes presses; a click on
// the backdrop calls `onClose`. Only what the layer holds and its backdrop take presses.
export function Overlay({
  layer = 'top',
  backdrop = 'dim',
  slot = 'menu',
  onClose,
  ref,
  children,
  ...rest
}: DivAttrs & {
  layer?: OverlayLayer
  backdrop?: Backdrop
  // The motion slot of what it holds: its dim backdrop fades in step with it.
  slot?: PlaySlot
  onClose: () => void
  ref?: Ref<HTMLDivElement>
  children: ReactNode
}) {
  const dismiss = useBackdrop(onClose)
  // During sheet entry a focused row can still be below the viewport. Clipping keeps focus
  // from scrolling the whole layer (including the scrim) while the panel itself can scroll.
  return (
    <div
      {...rest}
      ref={ref}
      className={`pointer-events-none fixed inset-x-0 top-app h-app overflow-clip overscroll-contain *:pointer-events-auto ${OVERLAY_Z[layer]}`}
    >
      <LayerMark />
      {backdrop !== 'none' && (
        <div
          ref={backdrop === 'dim' ? playsBehind(slot) : undefined}
          data-backdrop
          aria-hidden
          {...dismiss}
          className={`absolute inset-0${backdrop === 'dim' ? ' bg-scrim/40' : ''}`}
        />
      )}
      {children}
    </div>
  )
}

// The shape of every panel that floats over the app.
const FLOAT_SHAPE = 'rounded-2xl edge-outline-variant'

// Where a floating panel sits in the app's area: `center` (a card in the middle), `center-wide`
// (a wide one), `palette` (top middle, as high as what it holds; `palette-full` always its full
// height), `header-end` (under the end of the header) and `rail-top` (beside the top of the rail).
export type FloatPlace =
  'center' | 'center-wide' | 'palette' | 'palette-full' | 'header-end' | 'rail-top'

const FLOAT_PLACE: Record<FloatPlace, string> = {
  center: 'inset-0 m-auto h-fit max-h-[85%] w-[min(28rem,calc(100%-2rem))]',
  'center-wide': 'inset-0 m-auto h-fit max-h-float-sheet w-dialog-wide',
  palette: 'top-palette left-1/2 max-h-palette w-palette -translate-x-1/2',
  'palette-full': 'top-palette left-1/2 h-palette w-palette -translate-x-1/2',
  'header-end': 'top-13 right-3 h-popover w-104 max-w-screen-inset',
  'rail-top': 'top-2 left-20 max-h-pane w-104 max-w-[calc(100%-6rem)]',
}

export type AnchoredSize = 'card' | 'profile' | 'list' | 'text' | 'picker'

const ANCHORED_SIZE: Record<AnchoredSize, string> = {
  card: 'max-h-screen-inset w-75 max-w-screen-inset',
  profile: 'max-h-screen-inset w-88 max-w-screen-inset',
  list: 'max-h-popover w-104 max-w-popover',
  text: 'max-h-float w-112 max-w-screen-inset',
  picker: 'h-110 max-h-screen-inset w-110 max-w-screen-inset',
}

// How a panel that is not a sheet is placed: by a named place in the app's area, or (`style`) at
// a measured place in the window, unseen until it is measured.
interface Floating {
  look: string
  style?: CSSProperties
  unseen?: boolean
  backdrop: Backdrop
}

interface PanelProps extends DivAttrs {
  sheet: boolean
  floating: Floating
  layer?: OverlayLayer
  height?: SheetHeight
  surface?: SheetSurface
  grip?: boolean
  scroll?: boolean
  selectable?: boolean
  role?: 'dialog' | 'menu'
  motion?: PlaySlot
  onClose: () => void
  overlay?: DivAttrs
  ref: RefObject<HTMLDivElement | null>
  children: ReactNode
}

// On a profile this sits over just the top center of the banner, beside the preview button.
export function SheetGrip({ overBanner = false }: { overBanner?: boolean }) {
  return (
    <div
      data-sheet-grip=""
      aria-hidden
      className={`flex shrink-0 cursor-grab touch-none justify-center select-none active:cursor-grabbing ${
        overBanner ? 'absolute top-0 left-1/2 z-raised h-7 w-20 -translate-x-1/2 pt-2' : 'pt-3 pb-2'
      }`}
    >
      <div
        className={`h-1 w-8 rounded-full ${
          overBanner
            ? 'bg-surface-container-highest/80 ring-1 ring-outline-variant'
            : 'bg-outline-variant'
        }`}
      />
    </div>
  )
}

// The one element tree of every sheet, floating panel and anchored panel: an `Overlay` and the
// panel on it.
function Panel({
  sheet,
  floating,
  layer,
  height = 'fit',
  surface = 'high',
  grip = true,
  // A content-sized panel may grow past the viewport, e.g. a call's participant list.
  // Taller sheet modes give their list a separate scroller under a fixed header.
  scroll = height === 'fit',
  selectable = true,
  role = 'dialog',
  motion,
  onClose,
  overlay,
  ref,
  style,
  children,
  ...rest
}: PanelProps) {
  const dismiss = useEffectEvent(onClose)
  const [dragY, setDragY] = useState<number | null>(null)
  const settles = useSlotPlays('sheet')
  useLayoutEffect(() => {
    const panel = ref.current
    if (sheet && panel) return watchSheetDrag(panel, setDragY, dismiss)
  }, [sheet, ref])
  // Keep the finger's translation independent of the entry animation's transform.
  const drag =
    dragY !== null
      ? { translate: `0 ${dragY}px`, transition: 'none' }
      : settles
        ? { transition: 'translate var(--motion-short) var(--motion-standard)' }
        : undefined
  const backdrop = sheet ? 'dim' : floating.backdrop
  const slot: PlaySlot = sheet ? 'sheet' : (motion ?? (role === 'menu' ? 'menu' : 'dialog'))
  const unseen = !sheet && floating.unseen === true
  const look = sheet
    ? `absolute inset-x-0 bottom-0 ${SHEET_HEIGHT[height]} ${FUNCTIONAL.sheetUp} rounded-t-3xl safe-x pb-[max(var(--space-md),env(safe-area-inset-bottom))]`
    : `${floating.look} ${FLOAT_SHAPE}${unseen ? ' pointer-events-none invisible' : ''}`
  return (
    <Overlay {...overlay} layer={layer} backdrop={backdrop} slot={slot} onClose={onClose}>
      <div
        {...rest}
        ref={unseen ? ref : plays(slot, ref)}
        role={role}
        data-sheet={sheet ? '' : undefined}
        aria-modal={role === 'dialog' && backdrop !== 'none' ? 'true' : undefined}
        style={{ ...(sheet ? drag : floating.style), ...style }}
        className={`vt-menu ${look} flex flex-col ${SURFACE[surface]} shadow-elevation-3 outline-none ${
          scroll ? 'overflow-y-auto overscroll-contain' : 'overflow-hidden'
        }${selectable ? '' : ' select-none'}`}
      >
        {sheet && grip && <SheetGrip />}
        {children}
      </div>
    </Overlay>
  )
}

// A panel on an `Overlay`. As a `sheet` (on a phone) it rises from the bottom of the app over a dim
// backdrop. Pull the grip or the top of the content down to close. `fit` is as high as what it holds
// (85% at most), `list` too but at least 16rem (a list that loads), `half` 60% and `tall` 85% of
// the app. Otherwise it floats at `float.place` in the app's area, over `float.backdrop`. A
// `scroll` panel scrolls itself (the default for `fit`). Turn off `selectable` to keep a long press
// from selecting text. A dialog floating without a backdrop is nonmodal.
// What it holds keeps its state when it turns from a sheet to a floating panel. `overlay` takes
// the handlers of the layer under it.
export function Sheet({
  sheet = true,
  float,
  ref,
  onKeyDown,
  ...panel
}: Omit<PanelProps, 'sheet' | 'floating' | 'ref'> & {
  ref?: Ref<HTMLDivElement>
  sheet?: boolean
  float?: { place: FloatPlace; backdrop?: Backdrop }
}) {
  const root = useRef<HTMLDivElement>(null)
  useImperativeHandle(ref, () => root.current!, [])
  const backdrop = float?.backdrop ?? 'dim'
  const modal = panel.role !== 'menu' && (sheet || backdrop !== 'none')
  useLayerFocus(root, { active: modal, avoidEditor: sheet })
  // A disabled action can leave focus on the document instead of inside the panel.
  useEscape(e => {
    if (modal && root.current && !layerAbove(root.current)) {
      e.preventDefault()
      panel.onClose()
    }
  })
  return (
    <Panel
      tabIndex={modal ? -1 : undefined}
      {...panel}
      ref={root}
      sheet={sheet}
      floating={{ look: `absolute ${FLOAT_PLACE[float?.place ?? 'center']}`, backdrop }}
      onKeyDown={event => {
        onKeyDown?.(event)
        if (
          !modal ||
          event.defaultPrevented ||
          event.isPropagationStopped() ||
          event.nativeEvent.isComposing ||
          layerAbove(event.currentTarget)
        )
          return
        if (event.key === 'Tab' && panel.overlay?.onKeyDown)
          keepTabInside(event.currentTarget, event)
        if (event.key === 'Escape') {
          event.preventDefault()
          event.stopPropagation()
          panel.onClose()
        }
      }}
    />
  )
}

// What an anchored panel is placed by on a wide screen: beside an element (`side` of it, default
// under it; its `start` or `end` edge on the element's), or at a point (a press on `from`).
export type Anchor =
  | { el: RefObject<HTMLElement | null> | HTMLElement | null; side?: Side; align?: Align }
  | { point: Point; from?: HTMLElement | null }

const anchorElement = (anchor: Anchor) =>
  'point' in anchor
    ? (anchor.from ?? null)
    : anchor.el && 'current' in anchor.el
      ? anchor.el.current
      : anchor.el

// Where a panel `root` of the size it has now goes for `anchor`, kept inside the window; null
// until measured and while `on` is false. Follows the window, the page scrolling and the panel
// growing.
function usePlaced(root: RefObject<HTMLElement | null>, anchor: Anchor, on: boolean) {
  const [at, setAt] = useState<Placed | null>(null)
  const latest = useRef(anchor)
  useLayoutEffect(() => {
    latest.current = anchor
  })
  const x = 'point' in anchor ? anchor.point.x : null
  const y = 'point' in anchor ? anchor.point.y : null
  const el = anchorElement(anchor)
  const side = 'point' in anchor ? null : anchor.side
  const align = 'point' in anchor ? null : anchor.align
  useLayoutEffect(() => {
    const panel = root.current
    if (!on || !panel) return
    const target = 'point' in latest.current ? null : anchorElement(latest.current)
    return watchFloating(panel, target, (size, area, rtl) => {
      const a = latest.current
      const where =
        'point' in a
          ? { point: a.point }
          : {
              rect: anchorElement(a)?.getBoundingClientRect() ?? null,
              side: a.side,
              align: a.align,
            }
      const next = placeAnchored(where, size, area, rtl)
      setAt(cur =>
        cur &&
        cur.top === next.top &&
        cur.left === next.left &&
        cur.transformOrigin === next.transformOrigin
          ? cur
          : next
      )
    })
  }, [root, on, x, y, el, side, align])
  return on ? at : null
}

export function Drawer({
  side,
  label,
  opener,
  active = true,
  dragging = false,
  onClose,
  children,
}: {
  side: DrawerSide
  label: string
  opener: HTMLElement | null
  active?: boolean
  dragging?: boolean
  onClose: () => void
  children: ReactNode
}) {
  const root = useRef<HTMLDivElement>(null)
  useLayerFocus(root, { active, opener })
  useEscape(e => {
    if (active && root.current && !layerAbove(root.current) && !e.defaultPrevented) {
      e.preventDefault()
      onClose()
    }
  }, 'page')
  const slot = side === 'left' ? 'drawer' : 'panel'
  const place =
    side === 'left'
      ? 'left-0 bg-surface-container-lowest safe-l-0'
      : 'right-0 bg-surface-container-low safe-r-0'
  return (
    <Overlay
      layer="page"
      data-drawer={side}
      slot={slot}
      onClose={onClose}
      {...(dragging ? still : {})}
    >
      <div
        ref={plays(slot, root)}
        data-drawer-panel
        role={active ? 'dialog' : undefined}
        inert={!active}
        aria-modal={active || undefined}
        aria-label={label}
        tabIndex={-1}
        className={`absolute inset-y-0 flex max-w-full shadow-elevation-3 outline-none ${place}`}
      >
        {children}
        <div className="sr-only focus-within:not-sr-only focus-within:absolute focus-within:top-0 focus-within:right-0">
          <CloseButton onClick={onClose} />
        </div>
      </div>
    </Overlay>
  )
}

const stop = (e: SyntheticEvent) => e.stopPropagation()

const EscapeInside = createContext<{ current: (() => boolean) | null } | null>(null)

// What an anchored panel holds may take Esc before the panel closes: `take` says whether it did
// (it closed something of its own).
export function useEscapeInside(take: () => boolean) {
  const slot = useContext(EscapeInside)
  useEffect(() => {
    if (!slot) return
    slot.current = take
    return () => {
      if (slot.current === take) slot.current = null
    }
  }, [slot, take])
}

// A panel that belongs to what opened it: on a wide screen it floats beside its `anchor`, on a
// phone (`sheetOn="narrow"`; `touch`: on any touch screen too) it is a bottom sheet. It is one
// element tree in both, so what it holds keeps its state when the screen changes. The panel owns
// everything but its content: its place, layer, surface and size; closing on Esc, on a press
// outside it (a press on its anchor or on a `toggle` control is left to that control) and, anchored
// to a point, on scrolling or resizing; focus (it takes focus as it opens unless its content did,
// keeps Tab inside a sheet, and gives focus back as it closes); and closing by pulling the sheet
// down. While something is open above it, it leaves Esc and presses
// to that. `isolated` keeps presses and keys in it from reaching what opened it, and a long press
// on its sheet from showing the browser's menu. `raised` puts it above dialogs. Children given as
// a function learn whether it is a sheet now.
export function Anchored({
  anchor,
  size = 'list',
  sheetOn = 'narrow',
  raised = false,
  height,
  surface,
  grip,
  scroll,
  isolated = false,
  toggle,
  label,
  labelledBy,
  onClose,
  children,
}: {
  anchor: Anchor
  size?: AnchoredSize
  sheetOn?: 'narrow' | 'touch'
  raised?: boolean
  height?: SheetHeight
  surface?: SheetSurface
  grip?: boolean
  scroll?: boolean
  isolated?: boolean
  toggle?: string
  label?: string
  labelledBy?: string
  onClose: () => void
  children: ReactNode | ((sheet: boolean) => ReactNode)
}) {
  const narrow = useMedia(SHEET_QUERY)
  const coarse = useMedia(COARSE_QUERY)
  const sheet = narrow || (sheetOn === 'touch' && coarse)
  const root = useRef<HTMLDivElement>(null)
  const at = usePlaced(root, anchor, !sheet)
  const shown = sheet || at !== null
  const inside = useRef<(() => boolean) | null>(null)
  const live = useRef({ anchor, toggle, sheet, onClose })
  useLayoutEffect(() => {
    live.current = { anchor, toggle, sheet, onClose }
  })
  useEffect(() => {
    const close = () => live.current.onClose()
    panels.add(close)
    return () => void panels.delete(close)
  }, [])

  useEffect(() => {
    const mine = (e: KeyboardEvent) => {
      const panel = root.current
      return e.key === 'Escape' &&
        !e.isComposing &&
        !e.defaultPrevented &&
        panel &&
        !layerAbove(panel)
        ? panel
        : null
    }
    // Esc with the focus in the panel is the panel's alone; elsewhere it is the panel's only when
    // nothing before it took it.
    const onKeyFirst = (e: KeyboardEvent) => {
      const panel = mine(e)
      if (!panel || !panel.contains(document.activeElement)) return
      e.preventDefault()
      e.stopPropagation()
      if (!inside.current?.()) live.current.onClose()
    }
    const onKey = (e: KeyboardEvent) => {
      if (!mine(e)) return
      e.preventDefault()
      if (!inside.current?.()) live.current.onClose()
    }
    const outside = (e: Event) => {
      const now = live.current
      const panel = root.current
      const t = e.target
      if (now.sheet || !panel || !(t instanceof Node) || panel.contains(t)) return
      if (anchorElement(now.anchor)?.contains(t)) return
      if (now.toggle && t instanceof Element && t.closest(now.toggle)) return
      if (layerAbove(panel)) return
      now.onClose()
    }
    const pointed = 'point' in live.current.anchor
    const moved = (e: Event) => {
      if (!live.current.sheet) outside(e)
    }
    const resized = () => {
      if (!live.current.sheet) live.current.onClose()
    }
    window.addEventListener('keydown', onKeyFirst, true)
    window.addEventListener('keydown', onKey)
    document.addEventListener('pointerdown', outside, true)
    if (pointed) {
      document.addEventListener('wheel', moved, { capture: true, passive: true })
      window.addEventListener('resize', resized)
    }
    return () => {
      window.removeEventListener('keydown', onKeyFirst, true)
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('pointerdown', outside, true)
      document.removeEventListener('wheel', moved, true)
      window.removeEventListener('resize', resized)
    }
  }, [])

  useLayerFocus(root, {
    takeFocus: shown,
    trap: sheet && !isolated,
    avoidEditor: sheet,
    fallback: () => anchorElement(live.current.anchor),
  })

  const guard: DivAttrs = isolated
    ? {
        onMouseDown: stop,
        onPointerDown: stop,
        onTouchStart: stop,
        onTouchMove: stop,
        onTouchEnd: stop,
        onClick: stop,
        onKeyDown: stop,
        onContextMenu: e => {
          e.stopPropagation()
          if (sheet) e.preventDefault()
        },
      }
    : {}

  const panel = (
    <Panel
      sheet={sheet}
      floating={{
        look: `app-anchored fixed ${ANCHORED_SIZE[size]}`,
        style: at ?? undefined,
        unseen: at === null,
        backdrop: 'none',
      }}
      layer={raised ? 'top' : sheet ? 'page' : 'popover'}
      motion="menu"
      height={height}
      surface={surface}
      grip={grip}
      scroll={scroll}
      overlay={{ ...guard, 'data-popover': '' }}
      onClose={onClose}
      ref={root}
      tabIndex={-1}
      aria-label={label}
      aria-labelledby={labelledBy}
      onKeyDown={sheet && isolated ? e => keepTabInside(e.currentTarget, e) : undefined}
    >
      <EscapeInside.Provider value={inside}>
        {typeof children === 'function' ? children(sheet) : children}
      </EscapeInside.Provider>
    </Panel>
  )
  return typeof document === 'undefined' ? panel : createPortal(panel, document.body)
}

// The point a list that drops from a pane's header is anchored to: under the header, at the
// pane's end.
export function PaneCorner({ ref }: { ref: Ref<HTMLSpanElement> }) {
  return <span ref={ref} aria-hidden className="pointer-events-none absolute top-12 right-2" />
}

// The header of a side panel (thread, search).
export function PanelHeader<const L extends string>({
  icon: Icon,
  title,
  closeTitle,
  actor,
  actions,
  onClose,
}: {
  icon: LucideIcon
  title: string
  closeTitle: Said<L>
  actor?: ReactNode
  actions?: ReactNode
  onClose: () => void
}) {
  return (
    <header className="vt-title-bar flex min-h-14 shrink-0 items-center gap-2 border-b border-outline-variant px-4">
      <Icon size={18} aria-hidden className="shrink-0 text-on-surface-variant" />
      <h2 className="vt-title min-w-0 truncate font-medium">{title}</h2>
      {actor}
      <div className="ml-auto flex shrink-0 items-center gap-1">
        {actions}
        <IconButton icon={X} label={closeTitle} onClick={onClose} />
      </div>
    </header>
  )
}

// `size` picks the box (see `DialogSize`); `full` fills the screen on phones and `compact` is the
// small card of the add server dialog. `bare` chrome leaves the header, padding and scrolling to
// the children. `top` sits above other dialogs and full pages. Backdrops blur by default while
// the dialog slot has its full motion budget.
export function Dialog({
  title,
  onClose,
  children,
  full = false,
  compact = false,
  size,
  chrome = 'default',
  blurBackdrop = true,
  top = false,
  actor,
  layer = 'dialog',
  onEscape,
}: {
  title: string
  onClose: () => void
  children: ReactNode
  full?: boolean
  compact?: boolean
  size?: DialogSize
  chrome?: DialogChrome
  blurBackdrop?: boolean
  top?: boolean
  actor?: ReactNode
  layer?: EscapeLayer
  // What Esc does, when it does more than close.
  onEscape?: () => void
}) {
  const titleId = useId()
  const backdrop = useBackdrop(onClose)
  const blurs = useSlotBlurs('dialog')
  const panelRef = useRef<HTMLDivElement>(null)
  useLayerFocus(panelRef, { takeFocus: chrome === 'default' })
  const escape = onEscape ?? onClose
  useEscape(e => {
    if (!panelRef.current || layerAbove(panelRef.current)) return
    e.preventDefault()
    escape()
  }, layer)
  const fit = dialogLayout({
    size,
    full,
    compact,
    chrome,
    raised: top || layer === 'confirm',
    blur: blurBackdrop && blurs,
  })
  const panel =
    chrome === 'bare' ? (
      <div
        role="dialog"
        aria-modal="true"
        ref={plays('dialog', panelRef)}
        aria-label={title}
        tabIndex={-1}
        className={`vt-window ${fit.panel}`}
        style={fit.style}
      >
        {children}
      </div>
    ) : (
      <div
        ref={plays('dialog', panelRef)}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        className={`vt-window ${fit.panel}`}
        style={fit.style}
      >
        <div className={`vt-title-bar ${fit.header}`}>
          <h2
            id={titleId}
            className="vt-title line-clamp-2 min-w-0 flex-1 text-lg font-medium wrap-anywhere text-on-surface"
          >
            {title}
          </h2>
          {actor}
          <CloseButton onClick={onClose} compact={compact} />
        </div>
        {fit.body ? <div className={fit.body}>{children}</div> : children}
      </div>
    )
  return (
    <>
      {fit.blur && <div ref={playsBehind('dialog')} aria-hidden className={fit.blur} />}
      <div ref={playsBehind('dialog')} className={fit.backdrop} {...backdrop}>
        <LayerMark />
        {panel}
      </div>
    </>
  )
}

// A question in the browser's top layer, above every other layer (dialogs, calls, full pages), that
// must be answered before anything else goes on. It opens when mounted, focuses `initialFocus`, and
// gives focus back when unmounted. Esc (and, with `backdrop`, a click beside it) calls `onCancel`.
// `onOpen` adds behaviour to the open element and returns what undoes it. An `onTop` dialog opens
// after everything else mounted with it, so it sits above another top dialog opened at once (a
// consent prompt over the app it guards). A `wide` one lays its children out as a column.
// It is named by the element `labelledBy` points to, or by `label` when it shows no title.
export function TopDialog({
  labelledBy,
  label,
  describedBy,
  actions,
  wide = false,
  backdrop = false,
  onTop = false,
  initialFocus,
  onCancel,
  onKeyDown,
  onOpen,
  children,
}: ({ labelledBy: string; label?: undefined } | { labelledBy?: undefined; label: string }) & {
  describedBy?: string
  actions?: ReactNode
  wide?: boolean
  backdrop?: boolean
  onTop?: boolean
  initialFocus?: RefObject<HTMLElement | null>
  onCancel: () => void
  onKeyDown?: (e: ReactKeyboardEvent<HTMLDialogElement>) => void
  onOpen?: (el: HTMLDialogElement) => (() => void) | void
  children: ReactNode
}) {
  const ref = useRef<HTMLDialogElement>(null)
  const beside = useBackdrop(onCancel)
  const opened = useRef(onOpen)
  const first = useRef(initialFocus)
  const useOpen = useRef(onTop ? useEffect : useLayoutEffect).current
  useOpen(() => {
    const el = ref.current!
    const opener = document.activeElement
    el.showModal()
    const leave = markTopDialog(el)
    first.current?.current?.focus()
    const undo = opened.current?.(el)
    return () => {
      undo?.()
      leave()
      el.close()
      queueMicrotask(() => restoreLayerFocus(opener))
    }
  }, [])
  return (
    <dialog
      ref={ref}
      aria-modal="true"
      aria-labelledby={labelledBy}
      aria-label={label}
      aria-describedby={describedBy}
      onCancel={e => {
        e.preventDefault()
        if (!layerAbove(e.currentTarget)) onCancel()
      }}
      onKeyDown={e => {
        e.stopPropagation()
        if (layerAbove(e.currentTarget)) return
        onKeyDown?.(e)
        if (!e.nativeEvent.isComposing) keepTabInside(e.currentTarget, e)
      }}
      className={`fixed inset-visible-viewport m-auto max-h-dvh-85 w-[calc(100%-2*var(--app-float-edge))] flex-col overflow-hidden rounded-3xl bg-surface-container-high text-on-surface shadow-elevation-3 open:flex backdrop:bg-scrim/60 ${
        wide ? 'max-w-lg' : 'max-w-sm'
      }`}
      {...(backdrop ? beside : {})}
    >
      {/* The native dialog fits its contents. A zero flex basis can leave just the padding
          as its intrinsic height. Start at the body's natural height and shrink at the cap. */}
      <div
        className={`min-h-0 flex-auto overflow-y-auto overscroll-contain p-4 max-sm:px-3${wide ? ' flex flex-col' : ''}`}
      >
        {children}
      </div>
      {actions && (
        <footer className="max-h-dvh-35 shrink-0 overflow-y-auto border-t border-outline-variant px-4 py-2 max-sm:px-3">
          {actions}
        </footer>
      )}
    </dialog>
  )
}

// A full screen page over the app (invite, config link). Signed-out visitors can change
// the theme here. Signed-in users and guests can close the page and open Settings.
export function LinkPage<const L extends string>({
  closeTitle,
  onClose,
  children,
}: {
  closeTitle: Said<L>
  onClose: () => void
  children: ReactNode
}) {
  const authed = useStore(s => s.me !== null || s.guest)
  return (
    <div className="invite-backdrop fixed inset-x-0 top-app z-page flex h-app flex-col overflow-y-auto px-(--app-float-edge) pt-4 pb-[max(var(--space-lg),env(safe-area-inset-bottom))]">
      <header className="flex shrink-0 items-center justify-between pb-2">
        <img
          src="/rchat_logo.png"
          alt="RChat"
          className="h-9 w-auto min-w-0 object-contain object-left"
        />
        {authed ? (
          <IconButton icon={X} label={closeTitle} size="lg" onClick={onClose} />
        ) : (
          <ThemeToggle />
        )}
      </header>
      <main className="my-auto flex w-full justify-center py-3">{children}</main>
    </div>
  )
}

// Masked words whose reveal is shared, so the pieces of a word split by formatting open together.
const RevealedWords = createContext<{ open: Set<string>; reveal: (word: string) => void } | null>(
  null
)

export function MaskedWords({
  children,
  open: shown,
}: {
  children: ReactNode
  open?: readonly string[]
}) {
  const [open, setOpen] = useState<Set<string>>(() => new Set(shown))
  const reveal = useCallback(
    (word: string) => setOpen(o => (o.has(word) ? o : new Set(o).add(word))),
    []
  )
  const value = useMemo(() => ({ open, reveal }), [open, reveal])
  return <RevealedWords.Provider value={value}>{children}</RevealedWords.Provider>
}

// A reveal scope for what's inside, unless one is around it already.
export function RevealScope({ children }: { children: ReactNode }) {
  const outer = useContext(RevealedWords)
  return outer ? children : <MaskedWords>{children}</MaskedWords>
}

// Whether the masked words under `word` were revealed in the scope around.
export const useRevealed = (word: string) => !!useContext(RevealedWords)?.open.has(word)

const MaskGroup = createContext<string | undefined>(undefined)

// The masked words inside open together under `word`, in the scope around them or their own.
export function MaskedTogether({ word, children }: { word: string; children: ReactNode }) {
  return (
    <RevealScope>
      <MaskGroup.Provider value={word}>{children}</MaskGroup.Provider>
    </RevealScope>
  )
}

// Elements that are controls: a masked word inside one may not be a control itself.
const CONTROL =
  'a[href],button,label,select,textarea,summary,[role=button],[role=link],[role=option],[role=menuitem],[role=menuitemcheckbox],[role=menuitemradio],[role=tab],[role=checkbox],[role=radio],[role=switch]'

// Where masked words render: `plain` text (each word a button), inside a `control` (plain
// spans), or not said (spans until the page shows they are outside any control).
const MaskMode = createContext<'plain' | 'control' | null>(null)

export function MaskControl({ children }: { children: ReactNode }) {
  return <MaskMode.Provider value="control">{children}</MaskMode.Provider>
}

export function MaskPlain({ children }: { children: ReactNode }) {
  const outer = useContext(MaskMode)
  return (
    <MaskMode.Provider value={outer === 'control' ? 'control' : 'plain'}>
      {children}
    </MaskMode.Provider>
  )
}

const useIsoLayoutEffect = typeof window === 'undefined' ? useEffect : useLayoutEffect

// A word the personal filter masked, shown until the page reloads. In plain text it is a button
// (click, tap, Enter or Space). Inside a control it is a span that a click or tap reveals; the
// row's context menu and the palette reveal it from the keyboard (`REVEAL_EVENT`).
export function MaskedWord({
  hidden,
  word: own,
  children,
}: {
  hidden: string
  word?: string
  children: ReactNode
}) {
  const shared = useContext(RevealedWords)
  const group = useContext(MaskGroup)
  const word = own ?? group
  const mode = useContext(MaskMode)
  const [mine, setMine] = useState(false)
  const [control, setControl] = useState(mode !== 'plain')
  const node = useRef<HTMLElement | null>(null)
  const shownRef = useRef<HTMLSpanElement>(null)
  const focused = useRef(false)
  const open = mine || (word !== undefined && !!shared && shared.open.has(word))
  const show = useCallback(() => {
    if (word !== undefined && shared) shared.reveal(word)
    else setMine(true)
  }, [word, shared])
  useIsoLayoutEffect(() => {
    if (open || mode === 'control') return
    setControl(!!node.current?.parentElement?.closest(CONTROL))
  }, [open, mode])
  useEffect(() => {
    const el = node.current
    if (open || !el) return
    el.addEventListener(REVEAL_EVENT, show)
    return () => el.removeEventListener(REVEAL_EVENT, show)
  }, [open, show, control])
  useEffect(() => {
    if (open && focused.current) shownRef.current?.focus()
  }, [open])
  if (open)
    return (
      <span ref={shownRef} tabIndex={-1} className="outline-none">
        {hidden}
      </span>
    )
  const reveal = (e: SyntheticEvent) => {
    e.preventDefault()
    e.stopPropagation()
    focused.current = document.activeElement === e.currentTarget
    show()
  }
  const keep = (el: HTMLElement | null) => {
    node.current = el
  }
  if (control)
    return (
      <span
        ref={keep}
        data-masked-word=""
        onClick={reveal}
        className="cursor-pointer rounded-sm underline decoration-dotted underline-offset-2 hover:bg-on-surface/10"
      >
        <span aria-hidden="true">{children}</span>
        <span className="sr-only">masked</span>
      </span>
    )
  return (
    <button
      ref={keep}
      type="button"
      data-masked-word=""
      aria-label="Masked word"
      title="Show masked word"
      onClick={reveal}
      className="inline cursor-pointer rounded-sm underline decoration-dotted underline-offset-2 hover:bg-on-surface/10 focus-visible:outline-2 focus-visible:outline-primary"
    >
      {children}
    </button>
  )
}

// Whether text written or owned by `by` is your own: your username, or your P2P identity inside
// a P2P conversation.
export const useOwnCheck = () => {
  const self = useLive(useChat().self)
  return (by?: string | null) => !!by && self === by
}

export const useOwn = (by?: string | null) => useOwnCheck()(by)

// Whether you created instance server `name`: its server, channel, category and role names are
// your own text.
export const useOwnServer = (name: string | null | undefined) =>
  useStore(s => {
    const me = s.me
    if (!me || !name) return false
    const creator = me.servers.find(x => x.name === name)?.creator ?? s.servers[name]?.creator
    return creator === me.username
  })

// Text as the personal profanity filter shows it, each masked word revealable. `code`: plain
// text that may hold markdown code, which stays as written. `file`: the name of a file. Your own
// text (`own`, or `by` you) is never masked.
export function Masked({
  text,
  code = false,
  file = false,
  by,
  own = false,
}: {
  text: string
  code?: boolean
  file?: boolean
  by?: string | null
  own?: boolean
}) {
  const mine = useOwn(by)
  const mask = useMask(own || mine, file)
  const shown = code ? maskOutsideCode(text, mask) : mask(text)
  return <MaskedText text={text} shown={shown} />
}

export function MaskedText({ text, shown }: { text: string; shown: string }) {
  if (shown === text) return <>{text}</>
  return (
    <>
      {maskRuns(text, shown).map((r, i) =>
        r.hidden === undefined ? (
          <Fragment key={i}>{r.text}</Fragment>
        ) : (
          <MaskedWord key={i} hidden={r.hidden}>
            {r.text}
          </MaskedWord>
        )
      )}
    </>
  )
}
