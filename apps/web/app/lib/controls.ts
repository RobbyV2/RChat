// The looks of the shared controls: buttons, icon buttons, list rows, section headings, badges and
// pills, each built from a fixed set of choices. The components in `components/controls.tsx` take
// these choices as props. A call site places a control in its parent with `Place` classes only
// (position, `auto` margins, flex and grid item sizing, display and reveal), never with spacing, color or
// type, so every control of a kind looks the same. On a coarse pointer every control is at least
// 44 px high (and an icon button 44 px wide); with a mouse it keeps its size.

import { rowInsetLook } from './layout'

export const tooltipText = (text: string | undefined) => ({ 'data-tooltip': text })

export type ButtonVariant =
  'filled' | 'tonal' | 'text' | 'danger' | 'filled-danger' | 'accept' | 'inverse' | 'inherit'
export type ButtonSize = 'sm' | 'md'
export type IconButtonTone =
  | 'plain'
  | 'inherit'
  | 'primary'
  | 'danger'
  | 'error'
  | 'tonal'
  | 'raised'
  | 'banner'
  | 'filled'
  | 'filled-danger'
  | 'overlay'
export type IconButtonSize = 'xs' | 'sm' | 'md' | 'lg' | 'xl'
export type IconButtonShape = 'round' | 'square'
export type RowTone = 'plain' | 'muted' | 'primary' | 'danger'
export type RowVariant = 'plain' | 'card' | 'menu' | 'menu-touch'
export type LinkTone = 'primary' | 'error' | 'muted' | 'strong' | 'inherit'
export type ChipVariant = 'pill' | 'reaction'
export type TileTone =
  | 'idle'
  | 'active'
  | 'add'
  | 'preview'
  | 'folder'
  | 'folder-open'
  | 'p2p'
  | 'p2p-active'
  | 'p2p-server'
  | 'p2p-server-active'
  | 'p2p-folder'
  | 'p2p-folder-open'
export type SideRowTone = 'plain' | 'strong' | 'primary' | 'heading' | 'section'
export type CallTone = 'idle' | 'on' | 'off' | 'danger' | 'accept' | 'quiet'
export type CallSize = 'sm' | 'md' | 'lg' | 'bar' | 'wide'
export type CardTone = 'plain' | 'low' | 'base' | 'outlined' | 'p2p'
export type CardPad = 'none' | 'sm' | 'md' | 'lg' | 'flush'
export type MediaShape = 'card' | 'round' | 'inherit'
export type WindowButtonKind = 'bar' | 'bar-close' | 'dot'
export type AppButtonStyle = 'plain' | 'primary' | 'danger'
export type TriTone = 'allow' | 'deny' | 'neutral'
export type BadgeTone = 'danger' | 'primary' | 'tertiary' | 'neutral' | 'outline' | 'error'

type Sign = '' | '-'
type Edge = 'top' | 'right' | 'bottom' | 'left' | 'inset' | 'inset-x' | 'inset-y' | 'start' | 'end'
type Margin = 'm' | 'mx' | 'my' | 'mt' | 'mr' | 'mb' | 'ml' | 'ms' | 'me'
type Length = `${number}` | `${number}/${number}` | 'px' | 'full' | 'auto' | 'app' | `[${string}]`
type Layer =
  | 'raised'
  | 'float'
  | 'popover'
  | 'page'
  | 'lightbox'
  | 'top'
  | 'palette'
  | 'banner'
  | 'drag'
  | 'chrome'
type Display = 'hidden' | 'flex' | 'inline-flex' | 'grid' | 'block'
type Size = 'w' | 'h' | 'size' | 'min-w' | 'min-h' | 'max-w' | 'max-h'
type Container = 'xs' | 'sm' | 'md' | 'lg' | 'xl' | '2xl' | '3xl' | '4xl' | '5xl' | '6xl' | 'prose'
type SharedUtility =
  | 'absolute'
  | 'relative'
  | 'fixed'
  | 'sticky'
  | `${Sign}${Edge}-${Length}`
  | `${Sign}translate-${'x' | 'y'}-${Length}`
  | `z-${Layer}`
  | `${Margin}-auto`
  | Display
  | 'invisible'
  | 'visible'
  | 'shrink-0'
  | 'grow'
  | 'flex-1'
  | 'flex-none'
  | 'flex-auto'
  | `self-${string}`
  | `justify-self-${string}`
  | `place-self-${string}`
  | `order-${string}`
  | `col-${string}`
  | `row-${string}`
  | 'w-full'
  | 'w-fit'
  | 'h-full'
  | 'h-app'
  | 'min-h-app'
  | 'min-w-0'
  | 'min-h-0'
  | 'max-w-full'
  | 'max-h-full'
  | `max-w-${Container}`
  | `overflow-${'' | 'x-' | 'y-'}${'auto' | 'hidden' | 'visible' | 'clip'}`
  | `overscroll-${'' | 'x-' | 'y-'}contain`
  | 'opacity-0'
  | 'opacity-100'
  | 'pointer-events-none'
  | 'pointer-events-auto'
  | 'group'
  | `group/${string}`
  | 'peer'
// A layout box may also have a fixed size (a rail, a media frame); a control's size is its look.
type LayoutUtility =
  SharedUtility | `${Size}-${number}` | `${Size}-${number}/${number}` | `basis-${number}`
type PlaceUtility = SharedUtility
type Breakpoint = 'sm' | 'md' | 'lg' | 'xl' | '2xl'
type Variant =
  | Breakpoint
  | `max-${Breakpoint}`
  | `@${Breakpoint | `max-${Breakpoint}`}`
  | 'pointer-coarse'
  | 'pointer-fine'
  | 'hover'
  | 'focus-visible'
  | 'focus-within'
  | 'disabled'
  | 'keyboard'
  | 'video-present'
  | `group-${'hover' | 'focus-within' | 'focus-visible' | `has-${string}`}${'' | `/${string}`}`
  | `peer-${string}`
  | `data-${string}`

// One word: variants (`md:`, `group-hover/x:`) in front of a placement utility.
type Word<W extends string, U extends string> = W extends `${infer V}:${infer Rest}`
  ? V extends Variant
    ? `${V}:${Word<Rest, U>}`
    : never
  : W extends U
    ? W
    : never

type Tokens<S extends string, U extends string> = S extends `${infer Head} ${infer Rest}`
  ? `${Word<Head, U>} ${Tokens<Rest, U>}`
  : Word<S, U>

// Space separated placement classes, checked word by word: `place="ml-auto shrink-0"`. A word that
// sets a look (spacing inside, color, type, size) does not type check, nor does a computed string.
export type Place<S extends string> = S & Tokens<S, PlaceUtility>

// Placement of a layout box in its parent: as `Place`, but the only margin is `auto` (pushing it to
// one side); the space around it comes from its parent's gap.
export type LayoutPlace<S extends string> = S & Tokens<S, LayoutUtility>

type SpacingUtility =
  `${Sign}${'p' | 'px' | 'py' | 'pt' | 'pb' | 'pl' | 'pr' | 'ps' | 'pe' | Margin | 'gap' | 'gap-x' | 'gap-y' | 'space-x' | 'space-y'}-${string}`
// What a layout box decides itself: how its children line up.
type FlowUtility =
  | `items-${string}`
  | `justify-${'start' | 'center' | 'end' | 'between' | 'around' | 'evenly'}`
  | `flex-${'col' | 'row' | 'wrap' | 'nowrap'}`
  | `flex-${'col' | 'row'}-reverse`

// One word of a look: any class but spacing, an arbitrary value or one the box sets itself.
type LookWord<W extends string> = string extends W
  ? never
  : W extends `${infer V}:${infer Rest}`
    ? `${V}:${LookWord<Rest>}`
    : W extends SpacingUtility | FlowUtility | `${string}[${string}` | `${string}(--${string}`
      ? never
      : W

type LookTokens<S extends string> = string extends S
  ? never
  : S extends `${infer Head} ${infer Rest}`
    ? `${LookWord<Head>} ${LookTokens<Rest>}`
    : LookWord<S>

// The classes a screen may give a layout box besides its placement: color, type, border, size on
// the size scale, state. A padding, margin or gap, an arbitrary value (`w-[13rem]`) or a computed
// string does not type check: the space in and around a box comes only from its props.
export type Look<S extends string> = S & LookTokens<S>

const words = (s: string) => s.split(/\s+/).filter(Boolean)

const DISPLAY: readonly string[] = [
  'hidden',
  'flex',
  'inline-flex',
  'inline-block',
  'grid',
  'block',
]
const POSITION: readonly string[] = ['absolute', 'relative', 'fixed', 'sticky']

// The control's own display and position (`base`), its look and its placement as one class list.
// A placement that sets the display (`hidden md:inline-flex`) or the position (`absolute`) takes
// the place of the control's own.
export const placed = (base: string, look: string, place?: string) => {
  if (!place) return base ? `${base} ${look}` : look
  const own = words(place)
  const kept = words(base).filter(
    w =>
      !own.some(
        p =>
          (DISPLAY.includes(w) && DISPLAY.includes(p)) ||
          (POSITION.includes(w) && POSITION.includes(p))
      )
  )
  return [...kept, look, ...own].join(' ')
}

// The focus ring without its color, for a control that sets the ring's color itself.
const FOCUS_BARE = 'app-control outline-offset-2 focus-visible:outline-2'
const INSET_FOCUS =
  '-outline-offset-2 focus-visible:outline-2 focus-visible:outline-primary app-control'
const FOCUS = `${FOCUS_BARE} focus-visible:outline-primary`
const HOVER = 'hover-idle:bg-on-surface/8'
// The state layer on a colored surface (a banner): a tint of the text color it inherits.
const HOVER_OWN = 'hover-idle:bg-current/10'
// What a control that is on shows, whichever ARIA attribute says so.
const ON =
  'pressed:bg-secondary-container pressed:text-on-secondary-container current:bg-secondary-container current:text-on-secondary-container selected:bg-secondary-container selected:text-on-secondary-container'
// The chosen one of a few icon buttons that are radio items.
const CHECKED = 'checked:bg-secondary-container checked:text-on-secondary-container'
// A control that stays focusable while it cannot be used (`aria-disabled`) is dimmed like a
// disabled one.
const OFF =
  'disabled:cursor-not-allowed disabled:opacity-65 soft-off:cursor-not-allowed soft-off:opacity-65'
const LABELLED = `${FOCUS} ${OFF} app-target`

const BUTTON_TONE: Record<ButtonVariant, string> = {
  filled: 'vt-button bg-primary text-on-primary hover-idle:state-layer',
  tonal: 'vt-button bg-secondary-container text-on-secondary-container hover-idle:state-layer',
  text: `text-primary ${HOVER}`,
  danger: `text-error ${HOVER}`,
  'filled-danger': 'bg-error text-on-error hover-idle:state-layer',
  accept: 'bg-status-green text-surface hover-idle:state-layer',
  inverse: 'bg-inverse-surface text-inverse-on-surface hover-idle:state-layer',
  inherit: HOVER_OWN,
}

const BUTTON_SIZE: Record<ButtonSize, string> = {
  sm: 'px-2 py-0.5',
  md: 'px-2 py-1',
}

// A text field, a select or a text area: its shape, 44 px high on a coarse pointer, and its edge,
// in the error color while what it holds is wrong.
export const fieldShapeLook =
  'app-field vt-field min-w-0 flex-1 rounded-xl px-3 py-1.5 text-base outline-none md:text-sm'
export const fieldEdge = (wrong: boolean) =>
  wrong ? 'edge-error' : 'edge-outline focus-visible:edge-primary'
export const fieldLook = `${fieldShapeLook} ${fieldEdge(false)}`
// The small field or select of a toolbar line (a search filter).
export const fieldSmallShapeLook =
  'rounded-lg bg-transparent px-2 py-1 text-base outline-none placeholder:text-on-surface-variant md:text-xs'
// A text area that holds a code to copy or paste whole.
export const fieldCodeLook = 'resize-none font-mono text-xs break-all md:text-xs'
export type FieldSize = 'sm' | 'md'
export const fieldSizeLook = (size: FieldSize) =>
  size === 'sm' ? fieldSmallShapeLook : fieldShapeLook

const FIELD_WIDTH = { 16: 'w-16', 20: 'w-20', 24: 'w-24', 28: 'w-28', 40: 'w-40' } as const
const FIELD_MAX = {
  24: 'max-w-24',
  28: 'max-w-28',
  32: 'max-w-32',
  36: 'max-w-36',
  40: 'max-w-40',
  48: 'max-w-48',
  56: 'max-w-56',
  60: 'max-w-60',
  72: 'max-w-72',
  80: 'max-w-80',
  96: 'max-w-96',
} as const
const FIELD_MIN = { 32: 'min-w-32', 36: 'min-w-36', 40: 'min-w-40', 48: 'min-w-48' } as const
const FIELD_BASIS = { 28: 'basis-28', 48: 'basis-48' } as const
const FIELD_SURFACE = {
  high: 'bg-surface-container-high',
  low: 'bg-surface-container-low',
} as const
const FIELD_TEXT = { xs: 'text-xs md:text-xs', base: 'md:text-base' } as const

// How a field, a select or a text area looks and how wide it is. Widths are steps of the spacing
// scale.
export interface FieldShape {
  // `sm` is the small field of a toolbar line.
  size?: FieldSize
  // What it holds is wrong: its edge takes the error color.
  wrong?: boolean
  // Takes the width of its place.
  fill?: boolean
  // In a row: takes the room left (true) or only its own width (false).
  grow?: boolean
  // Never narrower than what it shows (a select beside its label).
  fit?: boolean
  width?: keyof typeof FIELD_WIDTH
  maxWidth?: keyof typeof FIELD_MAX
  minWidth?: keyof typeof FIELD_MIN
  basis?: keyof typeof FIELD_BASIS
  // The surface it is filled with, where the page behind it is another.
  surface?: keyof typeof FIELD_SURFACE
  // The code face, for a key, an address or a code.
  mono?: boolean
  textSize?: keyof typeof FIELD_TEXT
  // What it holds reads as secondary text.
  muted?: boolean
  // Inside a heading set in capitals: its own text keeps its case.
  plainCase?: boolean
}

export const FIELD_SHAPE_KEYS = [
  'size',
  'wrong',
  'fill',
  'grow',
  'fit',
  'width',
  'maxWidth',
  'minWidth',
  'basis',
  'surface',
  'mono',
  'textSize',
  'muted',
  'plainCase',
] as const satisfies readonly (keyof FieldShape)[]

export const fieldClassOf = (shape: FieldShape, fillByDefault: boolean) => {
  const { size = 'md', wrong = false, fill = fillByDefault, grow, fit = false } = shape
  const base = fieldSizeLook(size)
    .split(' ')
    .filter(w => !(grow === false && w === 'flex-1') && !(fit && w === 'min-w-0'))
  const more = [
    fieldEdge(wrong),
    shape.muted ? 'text-on-surface-variant' : 'text-on-surface',
    'disabled:opacity-60',
    fill && 'w-full',
    grow === true && size === 'sm' && 'min-w-0 flex-1',
    grow === false && 'flex-none',
    fit && 'w-auto min-w-fit',
    shape.width !== undefined && FIELD_WIDTH[shape.width],
    shape.maxWidth !== undefined && FIELD_MAX[shape.maxWidth],
    shape.minWidth !== undefined && FIELD_MIN[shape.minWidth],
    shape.basis !== undefined && FIELD_BASIS[shape.basis],
    shape.surface && FIELD_SURFACE[shape.surface],
    shape.mono && 'font-mono',
    shape.textSize && FIELD_TEXT[shape.textSize],
    shape.plainCase && 'tracking-normal normal-case',
  ]
  return [...base, ...more.filter(w => typeof w === 'string')].join(' ')
}
// The label above a field.
export const fieldLabelLook = 'text-xs font-medium tracking-wide text-on-surface-variant uppercase'

// A labelled button: 24 px (`sm`) or 28 px (`md`) high with a mouse.
export const buttonLook = (variant: ButtonVariant, size: ButtonSize) =>
  `app-pill ${size === 'md' ? 'app-pill-md ' : ''}gap-1 ${BUTTON_SIZE[size]} wrap-anywhere text-sm font-medium ${BUTTON_TONE[variant]} ${LABELLED}`

export const BUTTON_ICON: Record<ButtonSize, number> = { sm: 16, md: 18 }

const ICON_TONE: Record<IconButtonTone, string> = {
  plain: `vt-tool text-on-surface-variant ${HOVER} hover-idle:text-on-surface`,
  inherit: HOVER,
  primary: `text-primary ${HOVER}`,
  danger: `text-on-surface-variant ${HOVER} hover-idle:text-error`,
  error: `text-error ${HOVER}`,
  tonal:
    'vt-icon-button bg-surface-container-high text-on-surface-variant hover-idle:bg-surface-container-highest hover-idle:text-on-surface',
  raised:
    'bg-surface-container-highest text-on-surface shadow-elevation-2 hover-idle:bg-surface-bright',
  // On a server's banner: a chip of the color the header sets in `--gear-chip`.
  banner:
    'bg-gear-chip text-on-surface shadow-elevation-1 hover-idle:bg-surface-container-highest focus-visible:outline-hdr-gear',
  filled: BUTTON_TONE.filled,
  'filled-danger': BUTTON_TONE['filled-danger'],
  overlay: 'bg-scrim/70 text-on-scrim hover-idle:bg-scrim/85',
}

const ICON_BOX: Record<IconButtonSize, string> = {
  xs: 'size-5',
  sm: 'size-7',
  md: 'size-8',
  lg: 'size-9',
  xl: 'size-11',
}

export const ICON_SIZE: Record<IconButtonSize, number> = { xs: 12, sm: 16, md: 18, lg: 20, xl: 24 }

// The type step of an emoji shown in place of the icon.
export const GLYPH_TEXT: Record<IconButtonSize, string> = {
  xs: 'font-emoji text-xs leading-none',
  sm: 'font-emoji text-sm leading-none',
  md: 'font-emoji text-base leading-none',
  lg: 'font-emoji text-[min(1.25rem,32px)] leading-none',
  xl: 'font-emoji text-[min(1.5rem,32px)] leading-none',
}

// The box an icon button has with a mouse: what sits over the icon (a badge) is placed in it, so
// it stays by the icon when the button grows on a coarse pointer.
export const iconBoxLook = (size: IconButtonSize) =>
  `${ICON_BOX[size]} relative flex items-center justify-center`

// An icon only button: a 20 (inside a chip), 28, 32, 36 or 44 px circle (or rounded square) with its
// icon in the middle. On a coarse pointer it reserves a full 44 px, including inside a chip.
// `aria-pressed` shows it on, `aria-expanded` on
// a button with a popup shows the popup open (the `pressed:` and `expanded:` variants of
// globals.css). Hit boxes never extend into an adjacent control.
export const iconButtonLook = (
  tone: IconButtonTone,
  size: IconButtonSize,
  shape: IconButtonShape = 'round'
) =>
  `${ICON_BOX[size]} app-icon-control shrink-0 items-center justify-center ${shape === 'round' ? 'rounded-full' : 'rounded-lg'} ${ICON_TONE[tone]} ${tone === 'banner' ? FOCUS_BARE : FOCUS} expanded:bg-on-surface/8 ${ON} ${CHECKED} ${OFF} app-target`

const ROW_TONE: Record<RowTone, string> = {
  plain: 'text-on-surface',
  muted: 'text-on-surface-variant hover-idle:text-on-surface',
  primary: 'text-primary',
  danger: 'text-error',
}

const ROW_VARIANT: Record<RowVariant, string> = {
  plain: `gap-3 rounded-lg px-3 py-2 text-sm ${HOVER}`,
  card: 'app-frame min-h-11 gap-3 rounded-xl bg-surface-container px-3 py-2 text-sm hover-idle:bg-surface-container-highest',
  menu: `vt-menu-item gap-2 rounded-lg px-3 py-1.5 text-sm ${HOVER} expanded:bg-on-surface/8`,
  'menu-touch': 'vt-menu-item min-h-11 shrink-0 gap-2 px-3 py-2 text-base active:bg-on-surface/8',
}

// A row of a list or menu: leading icon, label, trailing slot. A `card` row sits on its own
// surface and is 44 px high with any pointer; a `menu` row is an item of a menu (`menu-touch`: of
// a menu shown as a sheet). `aria-current`, `aria-selected` or `aria-pressed` marks the open one.
export const rowLook = (tone: RowTone, variant: RowVariant = 'plain') =>
  `app-target w-full min-w-0 items-center text-left ${ROW_TONE[tone]} ${ROW_VARIANT[variant]} ${INSET_FOCUS} ${ON} ${OFF}`

// A row of the channel sidebar (a channel, a voice channel, a link): inset from the sidebar's sides.
const sideRowLook = 'app-target mx-2 min-w-0 items-center gap-1.5 rounded-lg px-2 py-1.5 text-sm'

// The text field of a composer: it grows with its lines up to a height, inside the composer's
// own frame.
export const composerTextLook =
  'peer block max-h-40 w-full min-w-0 resize-none bg-transparent py-(--space-xs) text-base outline-none placeholder:whitespace-nowrap placeholder:text-transparent md:text-sm'

// A button inside a line of text (with an icon before its words, if any): it reads as a link and
// reserves the height of its touch target so wrapped links never steal each other's taps.
const LINK_TONE: Record<LinkTone, string> = {
  primary: 'font-medium text-primary',
  error: 'font-medium text-error',
  muted: 'text-on-surface-variant hover-idle:text-on-surface',
  strong: 'font-semibold text-on-surface',
  inherit: 'font-medium',
}

export type LinkSize = 'xs' | 'sm'
const LINK_SIZE: Record<LinkSize, string> = { xs: ' text-xs', sm: ' text-sm' }

// A link takes the type size of the text around it unless `size` names one.
export const linkLook = (tone: LinkTone = 'primary', underlined = false, size?: LinkSize) =>
  `max-w-full min-w-0 items-center gap-1 rounded-sm text-left wrap-anywhere ${LINK_TONE[tone]}${size ? LINK_SIZE[size] : ''} underline-offset-2 ${underlined ? 'underline' : 'hover-idle:underline'} ${LABELLED}`

// Reactions and thread actions share a line. Keep the hit area even when only the icon is shown.
// On a thread button the frame supplies the side padding around both the icon and the label.
export const chipLook = (on: boolean, variant: ChipVariant = 'pill') =>
  variant === 'reaction'
    ? `app-target [--app-touch-size:44px] min-h-7 data-[standalone]:min-h-6 min-w-7 max-w-full items-center justify-center gap-1 rounded-md px-1 data-[thread-chip]:px-0 text-sm wrap-anywhere tabular-nums select-none @max-[6rem]/reactions:px-0 ${INSET_FOCUS} ${OFF} ${HOVER} ${
        on
          ? 'font-semibold text-primary'
          : 'font-medium text-on-surface-variant hover-idle:text-on-surface expanded:text-primary'
      }`
    : `app-filter max-w-full min-w-0 items-center justify-center gap-1 border ${BUTTON_SIZE.sm} text-sm font-medium ${LABELLED} ${
        on
          ? 'border-transparent bg-secondary-container text-on-secondary-container'
          : `edge-outline text-on-surface-variant ${HOVER}`
      }`

// A chip that shows a value with a button that removes it: the button sits at its end, and the
// value keeps its distance from the start.
export const inputChipLook = `inline-flex max-w-full min-w-0 items-center gap-1 rounded-full bg-secondary-container p-0.5 text-sm text-on-secondary-container pointer-coarse:p-0`
export const inputChipValueLook = 'min-w-0 truncate pl-3'

// A tab of a tab list: the selected one is filled.
export const tabLook = `app-pill items-center justify-center gap-1 ${BUTTON_SIZE.sm} text-sm font-medium text-on-surface-variant ${HOVER} ${LABELLED} selected:bg-secondary-container selected:text-on-secondary-container`

// What covers a secret until pressed: a dashed box the width of its place.
export const coverLook = `app-target min-h-12 w-full items-center justify-center gap-2 rounded-xl border border-dashed border-outline-variant px-3 py-2 text-center text-sm text-on-surface-variant ${HOVER} hover-idle:text-on-surface ${FOCUS}`

export const sectionHeadingLook =
  'pb-1.5 pt-4 text-xs font-medium uppercase tracking-wide text-on-surface-variant first:pt-0'

const BADGE_TONE: Record<BadgeTone, string> = {
  danger: 'bg-danger text-on-danger',
  primary: 'bg-primary text-on-primary',
  tertiary: 'bg-tertiary-container text-on-tertiary-container',
  neutral: 'bg-surface-container-highest text-on-surface-variant',
  outline: 'edge-outline-variant text-on-surface-variant',
  error: 'bg-error-container text-on-error-container',
}

// Center the visible label in its flex badge by cap height. Engines without
// text-box trimming keep the centered line box.
export const badgeLabelLook = '[text-box-trim:trim-both] [text-box-edge:cap_alphabetic]'

export const badgeLook = (tone: BadgeTone) =>
  `h-4.5 min-w-4.5 shrink-0 items-center justify-center rounded-full px-1 text-2xs leading-none font-bold tabular-nums ${BADGE_TONE[tone]}`

// Keep a full line of room inside a pill even when the label's line box is trimmed.
export const pillLook = (tone: BadgeTone) =>
  `max-w-full min-h-5 min-w-0 items-center gap-1 rounded-full px-2 py-0.5 text-2xs leading-4 font-medium wrap-anywhere tabular-nums ${BADGE_TONE[tone]}`

// Looks of single controls that only one screen uses. Their padding is fixed here, like every
// control's, so the screen that places them sets none.

// A field of the API console: its border color says whether its value is valid.
export const consoleFieldLook =
  'w-full min-w-0 rounded-lg bg-transparent px-3 py-1.5 text-base outline-none placeholder:text-on-surface-variant/70 focus-visible:edge-primary md:text-sm'

// The border hugs the source names. On touch the links keep their own hit
// areas above and below the visible frame without adding more padding.
export const sourcePillLook =
  'relative isolate mt-0.5 flex min-h-7 w-fit max-w-full min-w-0 items-center gap-1 px-2 text-xs text-on-surface-variant [--app-touch-size:44px] before:pointer-events-none before:absolute before:inset-x-0 before:top-1/2 before:-z-10 before:h-7 before:min-h-5 before:-translate-y-1/2 before:rounded-lg before:border before:border-outline-variant/70 before:bg-surface-container-high'

// A destination within a line of message text.
export const placeLinkLook = `inline-flex max-w-full min-w-0 items-center gap-0.5 rounded-md bg-primary-container px-1.5 align-middle text-sm leading-5 font-semibold text-on-primary-container hover-idle:underline ${FOCUS} app-target`

// The server link and the channel link must keep separate tap targets even at
// double zoom, when a long name is wider than the available column.
export const sourceServerLook = 'flex max-w-9/20 min-w-0 pointer-coarse:min-w-(--app-touch-size)'

// A place named in that pill.
export const sourcePlaceLook =
  'flex min-w-0 items-center gap-1 rounded-sm font-semibold text-on-surface'

// A covered or removed embed, in place of its card.
export const embedNoteLook =
  'mt-1 flex w-fit max-w-md items-center gap-2 rounded-lg border-l-4 border-outline bg-surface-container py-2 pr-3 pl-3 text-sm'

// The quick actions floating over the top edge of a message row.
export const messageToolbarLook =
  'pointer-events-none absolute -top-5 right-3 flex items-center gap-0.5 rounded-lg edge-outline-variant bg-surface-raised p-0.5 opacity-0 shadow-elevation-1 group-hover:pointer-events-auto group-hover:opacity-100 data-open:pointer-events-auto data-open:opacity-100 pointer-fine:group-focus-within:pointer-events-auto pointer-fine:group-focus-within:opacity-100'

// A field of the sign-in form: its border color says whether its value is valid.
export const signInFieldLook = 'w-full min-w-0 rounded-lg bg-transparent px-3 py-1.5 outline-none'

// Someone in a voice channel, under its row in the sidebar.
export const sideSeatLook =
  'mr-2 ml-7 flex items-center gap-2 rounded-md px-2 py-1 text-sm text-on-surface-variant [&>button]:justify-center [&>button:hover]:bg-surface-raised [&>button:hover]:text-on-surface [&>button:active]:bg-surface-container-high pointer-coarse:[&>button]:min-h-11 pointer-coarse:[&>button]:min-w-11'

// The mark of a member muted by a moderator, on their tile.
export const muteBadgeLook = 'rounded-full bg-mute p-0.5 text-on-mute'

// An option of a poll: a full-width row with its bar behind the text.
export const pollOptionLook =
  'app-target relative flex min-h-10 w-full items-center gap-2 overflow-hidden rounded-xl px-3 py-2 text-left text-sm'

// The box that stands in for a hidden secret of any size (a QR code).
export const coverBoxLook =
  'flex items-center justify-center border border-dashed border-outline-variant p-4 text-center text-sm text-on-surface-variant'

// What a preview row holds, on one line.
export const inlineRowLook = 'flex min-w-0 items-center gap-1.5'

// Shared controls with a look of their own.

const TILE_TONE: Record<TileTone, string> = {
  idle: 'bg-surface-container-high text-on-surface hover-idle:bg-primary-container hover-idle:text-on-primary-container',
  active: 'bg-primary text-on-primary',
  add: 'bg-primary-container text-on-primary-container shadow-elevation-1 hover-idle:bg-primary hover-idle:text-on-primary',
  preview: 'border-2 border-dashed border-primary bg-surface-container-high text-on-surface',
  folder: 'folder-tile',
  'folder-open': 'folder-icon',
  p2p: 'bg-surface-container-high text-tertiary hover-idle:bg-tertiary-container hover-idle:text-on-tertiary-container',
  'p2p-active': 'bg-tertiary text-on-tertiary',
  'p2p-server':
    'border-2 border-dashed border-tertiary bg-surface-container-high text-on-surface hover-idle:bg-primary-container hover-idle:text-on-primary-container',
  'p2p-server-active': 'border-2 border-dashed border-on-primary bg-primary text-on-primary',
  'p2p-folder': 'folder-tile border-2 border-dashed border-tertiary',
  'p2p-folder-open': 'folder-icon-p2p',
}

// The tiles that stand for the open place.
const TILE_ON: Partial<Record<TileTone, true>> = {
  active: true,
  'p2p-active': true,
  'p2p-server-active': true,
}

// A tile of the rail: a 48 px rounded square holding a glyph, an avatar or an icon, with its
// badges on its corners.
export const tileLook = (tone: TileTone) =>
  `app-target vt-tile${TILE_ON[tone] ? ' vt-on' : ''} relative size-12 shrink-0 items-center justify-center rounded-2xl text-lg font-semibold ${TILE_TONE[tone]} ${FOCUS}`

// A small toggle of the rail that folds a group of tiles: a chip (`chip`) or whatever it holds
// (an avatar).
export const railToggleLook = (chip: boolean) =>
  `app-target relative shrink-0 items-center justify-center ${chip ? 'h-5 w-10 rounded bg-surface-container-high text-xs' : 'rounded-full'} ${FOCUS}`

const SIDE_TONE: Record<SideRowTone, string> = {
  plain: 'text-on-surface-variant',
  strong: 'font-semibold text-on-surface',
  primary: 'font-medium text-primary',
  heading: 'text-xs text-on-surface-variant hover-idle:text-on-surface',
  section: 'text-sm',
}

// A row of the channel sidebar one can press: the open one is filled, a `dim` one (muted) fades.
// A `heading` (of a category) or a `section` (of the conversations) folds the rows under it.
export const sideRowButtonLook = (tone: SideRowTone, dim = false) =>
  tone === 'heading' || tone === 'section'
    ? `app-target min-w-0 flex-1 items-center gap-1 rounded-md px-2 py-1.5 text-left font-medium ${SIDE_TONE[tone]} ${INSET_FOCUS}`
    : `${sideRowLook} shrink-0 text-left ${SIDE_TONE[tone]} ${INSET_FOCUS} ${HOVER} hover-idle:text-on-surface ${ON}${dim ? ' app-muted' : ''}`

const CALL_TONE: Record<CallTone, string> = {
  idle: 'bg-surface-container-highest text-on-surface hover-idle:bg-surface-bright',
  on: 'bg-on-surface text-surface hover-idle:bg-on-surface/85',
  off: 'bg-mute text-on-mute hover-idle:bg-mute-hover',
  danger: 'bg-danger text-on-danger hover-idle:state-layer',
  accept: BUTTON_TONE.accept,
  quiet: 'text-on-surface-variant hover-idle:bg-error/15 hover-idle:text-error',
}

const CALL_SIZE: Record<CallSize, string> = {
  sm: 'size-8',
  md: 'size-9',
  lg: 'size-11 sm:size-12',
  bar: 'h-8 flex-1',
  wide: 'h-11 w-16 sm:h-12 sm:w-18',
}

export const CALL_ICON: Record<CallSize, number> = { sm: 18, md: 16, lg: 20, bar: 16, wide: 20 }

// A round control of a call: mute, camera, share, leave, accept, decline.
export const callButtonLook = (tone: CallTone, size: CallSize) =>
  `shrink-0 items-center justify-center rounded-full app-target ${CALL_SIZE[size]} ${CALL_TONE[tone]} ${FOCUS} ${OFF}`

const CARD_TONE: Record<CardTone, string> = {
  plain: HOVER,
  low: 'app-frame bg-surface-container-low hover-idle:bg-surface-container-high',
  base: 'app-frame bg-surface-container hover-idle:bg-surface-container-highest',
  outlined: `edge-outline-variant ${HOVER} pressed:edge-primary`,
  p2p: 'border-2 border-dashed border-tertiary/70 bg-surface-container-low hover-idle:bg-tertiary-container hover-idle:text-on-tertiary-container',
}

const CARD_PAD: Record<CardPad, string> = {
  flush: 'gap-0',
  none: 'gap-3',
  sm: 'gap-2 p-2',
  md: 'gap-3 p-3',
  lg: 'gap-3 px-4 py-3',
}

// A card one can press: what it holds side by side (or one under the other, centered, when
// `column`), on a surface of its tone. `aria-pressed` and `aria-current` show it chosen.
export const cardButtonLook = (tone: CardTone, pad: CardPad, column: boolean) =>
  `min-w-0 ${pad === 'flush' ? 'rounded-none' : 'rounded-xl'} text-sm text-on-surface ${column ? 'flex-col items-center text-center' : 'items-center text-left'} ${CARD_PAD[pad]} ${CARD_TONE[tone]} ${LABELLED} ${ON}`

const MEDIA_SHAPE: Record<MediaShape, string> = {
  card: 'overflow-hidden rounded-xl',
  round: 'rounded-full',
  inherit: 'rounded-inherit',
}

// A picture one can press (an image that opens, a covered image, an avatar): the picture is the
// button, which adds only its focus ring.
export const mediaButtonLook = (shape: MediaShape, zoom: boolean) =>
  `relative w-fit max-w-full ${MEDIA_SHAPE[shape]} ${zoom ? 'cursor-zoom-in' : 'cursor-pointer'} ${FOCUS}`

// A button with nothing to show that covers its positioned parent: pressing the parent anywhere
// presses it. A `tint` one shades the parent under the mouse.
export type PressableShape = 'text' | 'round' | 'row'

const PRESSABLE_SHAPE: Record<PressableShape, string> = {
  text: `rounded-sm ${FOCUS}`,
  round: `rounded-full ${FOCUS}`,
  row: `w-full rounded-lg ${INSET_FOCUS}`,
}

// A button with no box of its own around what it holds: the pointer and the focus ring only,
// round around an avatar, inside the edge of a list row, and flowing in a line of text when
// `inline`.
export const pressableLook = (inline: boolean, shape: PressableShape) =>
  `max-w-full min-w-0 ${inline ? 'wrap-anywhere' : 'items-center'} cursor-pointer text-left ${PRESSABLE_SHAPE[shape]}`

export const hotspotLook = (tint: boolean) =>
  `absolute inset-0 cursor-pointer rounded-inherit ${INSET_FOCUS} ${tint ? 'hover-idle:bg-on-surface/5' : ''}`

// A color one can pick: a 32 px circle of that color, ringed when it is the chosen one.
export const swatchLook =
  'app-target size-8 items-center justify-center rounded-full edge-outline-variant outline-none focus-visible:ring-2 focus-visible:ring-primary focus-visible:ring-offset-2 focus-visible:ring-offset-surface-container-high pressed:ring-2 pressed:ring-primary pressed:ring-offset-2 pressed:ring-offset-surface-container-high'

// A native color well has the same edge and touch target as the adjacent text field.
export const colorInputLook = (square: boolean) =>
  `app-target ${square ? 'size-9' : 'h-auto min-h-8 w-12 self-stretch'} shrink-0 cursor-pointer rounded-lg edge-outline bg-transparent p-0.5`

// A switch with its label (and a hint under it) as one row to press.
export const switchRowLook = `w-full min-w-0 flex-wrap items-center justify-between gap-3 rounded-lg ${rowInsetLook} text-left text-sm ${HOVER} ${INSET_FOCUS} ${OFF} app-target`

// A radio or a check with its label (and a line under it) as one row to press, inset like a
// switch row. Its mark sits in a box one line of the label high, so it is on the middle of the
// first line whatever the type size and however many lines the label takes. On a coarse pointer
// a one-line row is 44 px high.
export const choiceRowLook = `app-target w-full min-w-0 cursor-pointer items-start gap-3 rounded-lg ${rowInsetLook} text-left text-sm text-on-surface ${HOVER} has-disabled:cursor-not-allowed has-disabled:opacity-65 pointer-coarse:py-(--space-md)`
export const choiceBoxLook = 'relative flex h-lh shrink-0 items-center'
// The native control, over its mark and unseen: it takes the clicks, the keys and the focus.
export const choiceInputLook = 'peer absolute inset-0 m-0 size-full cursor-[inherit] opacity-0'
const MARK = `pointer-events-none flex size-5 shrink-0 items-center justify-center border-2 border-outline text-transparent peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-primary`
// A radio's mark: a ring, and a dot in it when it is the chosen one.
export const radioMarkLook = `${MARK} rounded-full peer-checked:border-primary peer-checked:text-primary`
export const radioDotLook = 'size-2.5 rounded-full bg-current'
// A check's mark: a box, filled with a tick when it is on.
export const checkMarkLook = `${MARK} rounded-md peer-checked:border-primary peer-checked:bg-primary peer-checked:text-on-primary`
export const switchTrackLook =
  'ml-auto h-6 w-10 shrink-0 items-center rounded-full edge-outline bg-surface-container-highest p-0.5 group-checked/switch:justify-end group-checked/switch:border-transparent group-checked/switch:bg-primary group-checked/switch:ring-0'
export const switchThumbLook =
  'size-4.5 items-center justify-center rounded-full bg-outline text-primary group-checked/switch:bg-on-primary'

// A range: a full-width track in the primary color, 44 px high on a coarse pointer.
export const sliderLook = `app-target w-full min-w-0 accent-primary ${OFF} ${FOCUS}`

// A resize handle on the edge of a pane: an 8 px strip over the edge that shows a line in the
// primary color while pointed at, focused or dragged. Phones never show it.
export const resizeHandleLook = (axis: 'x' | 'y', edge: 'start' | 'end') =>
  `z-raised touch-none select-none outline-none before:absolute before:bg-primary before:opacity-0 before:transition-opacity hover:before:opacity-60 focus-visible:before:opacity-100 data-dragging:before:opacity-100 max-md:hidden ${
    axis === 'x'
      ? `relative w-2 shrink-0 self-stretch cursor-col-resize before:inset-y-0 before:left-1/2 before:w-0.5 before:-translate-x-1/2 ${edge === 'end' ? 'order-last' : 'order-first'}`
      : `absolute inset-x-0 h-2 cursor-row-resize before:inset-x-0 before:top-1/2 before:h-0.5 before:-translate-y-1/2 ${edge === 'end' ? '-bottom-1' : '-top-1'}`
  }`

// The box one ticks to select a row: it fills the row's leading edge, so the whole edge ticks it.
// Beside a list row (`row`) its box sits on the middle of the row's first line, and it stays 44 px
// high.
export const tickLook = (row = false, compact = false) =>
  `group/tick app-target shrink-0 outline-none ${
    compact
      ? `w-8 justify-center [--app-touch-size:44px] disabled:opacity-50 ${row ? 'self-stretch items-start pt-2' : 'h-8 items-center'}`
      : row
        ? 'items-start px-3 pt-2 pb-4'
        : 'items-start p-3'
  }`
export const tickBoxLook =
  'size-5 items-center justify-center rounded-md border-2 border-outline bg-surface group-hover/tick:border-primary group-focus-visible/tick:outline-2 group-focus-visible/tick:outline-primary group-checked/tick:border-primary group-checked/tick:bg-primary group-checked/tick:text-on-primary'

const WINDOW_KIND: Record<WindowButtonKind, string> = {
  bar: 'h-full w-11.5 text-on-surface hover:bg-on-surface/10 active:bg-on-surface/20',
  'bar-close':
    'h-full w-11.5 text-on-surface hover:bg-window-close hover:text-on-window-close active:bg-window-close/80 active:text-on-window-close',
  dot: 'size-6 rounded-full bg-on-surface/10 text-on-surface hover:bg-on-surface/20 active:bg-on-surface/30',
}

// A button of the window's title bar (minimize, maximize, close).
export const windowButtonLook = (kind: WindowButtonKind) =>
  `items-center justify-center ${INSET_FOCUS} ${WINDOW_KIND[kind]}`

// An emoji of the picker's grid: it fills its cell; the one the keys are on is ringed.
export const emojiCellLook = (touch: boolean) =>
  `min-w-0 aspect-square scroll-mt-9 scroll-mb-1 items-center justify-center rounded-xl font-emoji leading-none select-none ${touch ? 'text-[min(1.875rem,32px)] active:bg-surface-container-highest' : 'text-[min(1.5rem,30px)]'} selected:bg-secondary-container selected:ring-2 selected:ring-primary selected:ring-inset hover-idle:bg-surface-container-highest`

const APP_STYLE: Record<AppButtonStyle, string> = {
  plain: 'edge-outline text-on-surface hover-idle:bg-surface-container-highest',
  primary: BUTTON_TONE.filled,
  danger: BUTTON_TONE['filled-danger'],
}

// A button an app puts under its message, in the color of its style; `wide` is the closed face of
// a select menu.
export const appButtonStyleLook = (style: AppButtonStyle, wide: boolean) =>
  `app-target max-w-full cursor-pointer items-center gap-1 ${BUTTON_SIZE.md} text-sm font-medium ${wide ? 'w-full justify-between rounded-xl' : 'rounded-full'} ${APP_STYLE[style]} ${FOCUS} pressed:border pressed:border-transparent pressed:bg-secondary-container pressed:text-on-secondary-container ${OFF}`

const TRI_TONE: Record<TriTone, string> = {
  allow: 'pressed:bg-primary pressed:text-on-primary',
  deny: 'pressed:bg-error pressed:text-on-error',
  neutral: 'pressed:bg-surface-container-highest pressed:text-on-surface',
}

// One of the three states of a permission (allow, inherit, deny), side by side in one frame.
export const triLook = (tone: TriTone) =>
  `h-8 w-9 items-center justify-center text-on-surface-variant hover-idle:bg-on-surface/8 ${TRI_TONE[tone]} ${INSET_FOCUS} ${OFF} app-target`

// An option of a poll one can vote for: `pollOptionLook`, its border darker under the mouse and
// primary when it is the vote.
export const pollChoiceLook = `${pollOptionLook} edge-outline-variant hover-idle:edge-outline pressed:edge-primary ${FOCUS}`
