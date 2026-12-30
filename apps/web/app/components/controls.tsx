'use client'

import type {
  AnchorHTMLAttributes,
  ButtonHTMLAttributes,
  ComponentType,
  CSSProperties,
  HTMLAttributes,
  InputHTMLAttributes,
  SelectHTMLAttributes,
  TextareaHTMLAttributes,
  MouseEventHandler,
  ReactNode,
  Ref,
} from 'react'
import { Children, isValidElement, useId } from 'react'
import { Check, ChevronRight, Eye, LoaderCircle, X, type LucideIcon } from 'lucide-react'
import {
  BUTTON_ICON,
  CALL_ICON,
  GLYPH_TEXT,
  ICON_SIZE,
  appButtonStyleLook,
  badgeLabelLook,
  badgeLook,
  buttonLook,
  callButtonLook,
  cardButtonLook,
  checkMarkLook,
  chipLook,
  choiceBoxLook,
  choiceInputLook,
  choiceRowLook,
  colorInputLook,
  fieldCodeLook,
  FIELD_SHAPE_KEYS,
  fieldClassOf,
  fieldLabelLook,
  coverLook,
  inputChipLook,
  inputChipValueLook,
  emojiCellLook,
  hotspotLook,
  iconBoxLook,
  iconButtonLook,
  linkLook,
  mediaButtonLook,
  pillLook,
  placeLinkLook,
  placed,
  pollChoiceLook,
  pressableLook,
  radioDotLook,
  radioMarkLook,
  railToggleLook,
  rowLook,
  sectionHeadingLook,
  sideRowButtonLook,
  sliderLook,
  swatchLook,
  switchRowLook,
  switchThumbLook,
  switchTrackLook,
  tabLook,
  tickBoxLook,
  tickLook,
  tileLook,
  tooltipText,
  triLook,
  windowButtonLook,
  type AppButtonStyle,
  type BadgeTone,
  type ButtonSize,
  type ButtonVariant,
  type CallSize,
  type CallTone,
  type CardPad,
  type CardTone,
  type ChipVariant,
  type IconButtonShape,
  type IconButtonSize,
  type IconButtonTone,
  type LinkSize,
  type LinkTone,
  type MediaShape,
  type PressableShape,
  type Place,
  type FieldShape,
  type RowTone,
  type RowVariant,
  type SideRowTone,
  type TileTone,
  type TriTone,
  type WindowButtonKind,
} from '../lib/controls'
import type { Label, Said } from '../lib/label'
import { FUNCTIONAL } from '../lib/motion/functional'
import { look, plays } from '../lib/motion/play'
import { RowText } from './layout'
import { tabKeys } from './choice_keys'

type NativeButton = Omit<
  ButtonHTMLAttributes<HTMLButtonElement>,
  'className' | 'style' | 'title' | 'aria-label' | 'aria-pressed' | 'children'
>

type Placed<S extends string> = {
  // Where the control sits in its parent: layout classes only (see `Place`).
  place?: Place<S>
}

function ButtonContent({
  icon: Icon,
  size,
  busy = false,
  children,
}: {
  icon?: LucideIcon
  size: ButtonSize
  busy?: boolean
  children: ReactNode
}) {
  if (Icon) {
    const Mark = busy ? LoaderCircle : Icon
    return (
      <>
        <Mark
          size={BUTTON_ICON[size]}
          aria-hidden
          className={busy ? `shrink-0 ${FUNCTIONAL.spin}` : 'shrink-0'}
        />
        {children}
      </>
    )
  }
  if (!busy) return children
  return (
    <span className="grid min-w-0">
      <span className="col-start-1 row-start-1 opacity-0">{children}</span>
      <span className="col-start-1 row-start-1 flex items-center justify-center">
        <LoaderCircle size={BUTTON_ICON[size]} aria-hidden className={FUNCTIONAL.spin} />
      </span>
    </span>
  )
}

// A labelled button. `busy` replaces its icon or overlays its label, keeping its width and name.
// A repeatable action like "Show more" can keep keyboard focus during the request. Submit
// and reset buttons always use native disabled behavior while busy.
// `title` is for a longer description than the label, and `label` names it
// when its words are not always shown. `align="start"` starts a wide one's label at its edge;
// `raised` lifts one that floats over the page.
export function Button<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  variant = 'text',
  size = 'sm',
  icon: Icon,
  busy = false,
  align = 'center',
  raised = false,
  disabled,
  type = 'button',
  title,
  label,
  place,
  ref,
  children,
  ...rest
}: NativeButton &
  Placed<S> & {
    variant?: ButtonVariant
    size?: ButtonSize
    icon?: LucideIcon
    busy?: boolean | 'keep-focus'
    align?: 'center' | 'start'
    raised?: boolean
    title?: Said<T>
    label?: Said<L>
    ref?: Ref<HTMLButtonElement>
    children: ReactNode
  }) {
  const keeping = busy === 'keep-focus' && type === 'button' && !disabled
  return (
    <button
      type={type}
      {...rest}
      ref={ref}
      title={title}
      aria-label={label}
      disabled={disabled || (!!busy && !keeping)}
      aria-busy={!!busy || undefined}
      aria-disabled={keeping || rest['aria-disabled']}
      onClick={
        keeping
          ? event => {
              event.preventDefault()
              event.stopPropagation()
            }
          : rest.onClick
      }
      {...look('press')}
      className={placed(
        'inline-flex',
        `items-center ${align === 'start' ? 'justify-start text-left' : 'justify-center'} gap-1.5 ${buttonLook(variant, size)}${raised ? ' shadow-elevation-2' : ''}`,
        place
      )}
    >
      <ButtonContent busy={!!busy} icon={Icon} size={size}>
        {children}
      </ButtonContent>
    </button>
  )
}

type NativeAnchor = Omit<
  AnchorHTMLAttributes<HTMLAnchorElement>,
  'className' | 'style' | 'title' | 'aria-label' | 'children' | 'href'
>

type AnchorProps = NativeAnchor & {
  href: string
  replace?: boolean
  title?: string
  'aria-label'?: string
  className: string
  children: ReactNode
}

// An inline destination with the same shape in its pending, inaccessible and readable states.
export function PlaceAnchor({
  href,
  title,
  label,
  children,
  ...rest
}: NativeAnchor & {
  href?: string
  title: string
  label: string
  children: ReactNode
}) {
  return (
    <a {...rest} href={href} title={title} aria-label={label} className={placeLinkLook}>
      {children}
    </a>
  )
}

// A link that looks like a `Button` (a download, a page). `as` is the link element (the router's
// own link, which also takes `replace`), a plain `<a>` unless given.
export function ButtonLink<const S extends string = never>({
  as: Anchor = 'a',
  href,
  replace,
  variant = 'text',
  size = 'sm',
  icon: Icon,
  title,
  label,
  place,
  children,
  ...rest
}: NativeAnchor &
  Placed<S> & {
    as?: 'a' | ComponentType<AnchorProps>
    href: string
    replace?: boolean
    variant?: ButtonVariant
    size?: ButtonSize
    icon?: LucideIcon
    title?: string
    label?: string
    children: ReactNode
  }) {
  return (
    <Anchor
      href={href}
      {...rest}
      {...(replace === undefined ? {} : { replace })}
      title={title}
      aria-label={label}
      {...look('press')}
      className={placed(
        'inline-flex',
        `items-center justify-center gap-1.5 ${buttonLook(variant, size)}`,
        place
      )}
    >
      <ButtonContent icon={Icon} size={size}>
        {children}
      </ButtonContent>
    </Anchor>
  )
}

// A link that shows only an icon, like an `IconButton`: `label` names it and is its tooltip
// unless `tooltip` says otherwise.
export function IconLink<const S extends string = never>({
  href,
  icon: Icon,
  label,
  tooltip,
  tone = 'plain',
  size = 'md',
  shape = 'round',
  place,
  ...rest
}: NativeAnchor &
  Placed<S> & {
    href: string
    icon: LucideIcon
    label: string
    tooltip?: string
    tone?: IconButtonTone
    size?: IconButtonSize
    shape?: IconButtonShape
  }) {
  return (
    <a
      href={href}
      {...rest}
      {...tooltipText(tooltip ?? label)}
      aria-label={label}
      {...look('press')}
      className={placed('inline-flex', iconButtonLook(tone, size, shape), place)}
    >
      <Icon size={ICON_SIZE[size]} aria-hidden />
    </a>
  )
}

// A button that shows only an icon. `label` is its name for screen readers and its tooltip, so
// every icon button has both; `tooltip` replaces the tooltip when the name holds what a tooltip
// must not show (a name streamer mode hides) or should not repeat. `pressed` makes it a toggle; `children` (a badge, a dot) sits over
// the icon. `glyph` shows an emoji (or any small mark) in place of the icon. `grip` makes it a
// handle to drag by.
export function IconButton<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  icon: Icon,
  glyph,
  label,
  tooltip,
  tone = 'plain',
  size = 'md',
  shape = 'round',
  grip = false,
  pressed,
  type = 'button',
  place,
  ref,
  children,
  ...rest
}: NativeButton &
  Placed<S> &
  ({ icon: LucideIcon; glyph?: undefined } | { icon?: undefined; glyph: ReactNode }) & {
    label: Said<L>
    tooltip?: Said<T>
    tone?: IconButtonTone
    size?: IconButtonSize
    shape?: IconButtonShape
    grip?: boolean
    pressed?: boolean
    ref?: Ref<HTMLButtonElement>
    children?: ReactNode
  }) {
  const over = children !== undefined && children !== null && children !== false
  const mark = Icon ? (
    <Icon size={ICON_SIZE[size]} aria-hidden />
  ) : (
    <span aria-hidden className={GLYPH_TEXT[size]}>
      {glyph}
    </span>
  )
  return (
    <button
      type={type}
      {...rest}
      ref={ref}
      {...tooltipText(tooltip ?? label)}
      aria-label={label}
      aria-pressed={pressed}
      {...look('press')}
      className={placed(
        'inline-flex',
        `${iconButtonLook(tone, size, shape)}${grip ? ' cursor-grab touch-none' : ''}`,
        place
      )}
    >
      {over ? (
        <span className={iconBoxLook(size)}>
          {mark}
          {children}
        </span>
      ) : (
        mark
      )}
    </button>
  )
}

// A row of a menu or a list: leading icon (or `leading`, an avatar), label (and a line under it),
// trailing slot, and a chevron when it opens a page (`narrow`: only while the screen is narrow).
// `current` marks the open one (`page`: the page shown beside the list). `wrap` lets a long label
// wrap instead of cutting it short. `name`
// is what a screen reader calls it when its label alone does not say.
export function ListRow<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  icon: Icon,
  leading,
  label,
  description,
  trailing,
  chevron = false,
  tone = 'plain',
  variant = 'plain',
  current = false,
  pressed,
  wrap = false,
  type = 'button',
  title,
  name,
  place,
  ref,
  ...rest
}: Omit<NativeButton, 'name'> &
  Placed<S> & {
    icon?: LucideIcon
    leading?: ReactNode
    label: ReactNode
    pressed?: boolean
    name?: Said<L>
    description?: ReactNode
    trailing?: ReactNode
    chevron?: boolean | 'narrow'
    tone?: RowTone
    variant?: RowVariant
    current?: boolean | 'page'
    wrap?: boolean
    title?: Said<T>
    ref?: Ref<HTMLButtonElement>
  }) {
  return (
    <button
      type={type}
      {...tooltipText(title)}
      {...rest}
      ref={ref}
      aria-label={name}
      aria-current={current || undefined}
      aria-pressed={pressed}
      className={placed('flex', rowLook(tone, variant), place)}
    >
      {Icon && <Icon size={18} aria-hidden className="shrink-0" />}
      {leading}
      <RowText label={label} line={description} truncate={!wrap} />
      {trailing}
      {chevron && (
        <ChevronRight
          size={18}
          aria-hidden
          className={`shrink-0 ${chevron === 'narrow' ? 'md:hidden' : 'text-on-surface-variant'}`}
        />
      )}
    </button>
  )
}

// A button inside a line of text ("No friends yet. Add friend"): it reads as a link and keeps the
// line's height and type. `underlined` shows the line under it always, not only under the mouse.
export function LinkButton<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  tone = 'primary',
  underlined = false,
  size,
  type = 'button',
  title,
  label,
  place,
  ref,
  children,
  ...rest
}: NativeButton &
  Placed<S> & {
    tone?: LinkTone
    underlined?: boolean
    size?: LinkSize
    title?: Said<T>
    label?: Said<L>
    ref?: Ref<HTMLButtonElement>
    children: ReactNode
  }) {
  return (
    <button
      type={type}
      {...tooltipText(title)}
      {...rest}
      ref={ref}
      aria-label={label}
      className={placed('inline-flex', linkLook(tone, underlined, size), place)}
    >
      {children}
    </button>
  )
}

type ChipAction =
  | { as: 'action'; on?: never; radio?: never }
  | { as?: 'toggle' | 'radio' | 'switch' | 'tab'; on: boolean; radio?: boolean }

// A choice or an action under a message. Only choices carry a selection state.
// `plain` children are laid out as given (an emoji and a count) and not cut short.
export function Chip<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  on = false,
  radio = false,
  as = radio ? 'radio' : 'toggle',
  variant = 'pill',
  icon: Icon,
  plain = false,
  title,
  label,
  type = 'button',
  place,
  ref,
  children,
  ...rest
}: NativeButton &
  ChipAction &
  Placed<S> &
  (
    | { icon?: LucideIcon; label?: Said<L>; children: ReactNode }
    | { icon: LucideIcon; label: Said<L>; children?: never }
  ) & {
    variant?: ChipVariant
    plain?: boolean
    title?: Said<T>
    ref?: Ref<HTMLButtonElement>
  }) {
  const content = (
    <>
      {Icon && (
        <Icon
          size={variant === 'reaction' ? ICON_SIZE.sm : 14}
          aria-hidden
          className="max-h-6 max-w-6 shrink-0"
        />
      )}
      {variant === 'reaction' || plain || children === undefined ? (
        children
      ) : (
        <span className="truncate">{children}</span>
      )}
    </>
  )
  return (
    <button
      type={type}
      {...tooltipText(title)}
      {...rest}
      ref={ref}
      aria-label={label}
      role={as === 'toggle' || as === 'action' ? undefined : as}
      aria-checked={as === 'radio' || as === 'switch' ? on : undefined}
      aria-selected={as === 'tab' ? on : undefined}
      aria-pressed={as === 'toggle' ? on : undefined}
      {...(as === 'tab' ? tabKeys(on, rest.tabIndex !== undefined || !!rest.onKeyDown) : {})}
      {...look('press')}
      className={placed('inline-flex', chipLook(on, variant), place)}
    >
      {variant === 'reaction' && children !== undefined ? (
        <span
          data-reaction-face=""
          data-reaction-choice={as === 'action' ? undefined : ''}
          className={`inline-flex min-h-7 min-w-0 items-center justify-center gap-1 rounded-lg px-1 @max-[6rem]/reactions:px-0 ${
            on ? 'edge-primary bg-primary/15' : 'edge-outline-variant bg-surface-container-high'
          }`}
        >
          {content}
        </span>
      ) : (
        content
      )}
    </button>
  )
}

// A value shown as a chip, with a button at its end that removes it.
export function InputChip({
  remove,
  children,
}: {
  remove: { label: Label; run: () => void }
  children: ReactNode
}) {
  return (
    <span className={inputChipLook}>
      <span className={inputChipValueLook}>{children}</span>
      <IconButton icon={X} size="xs" label={remove.label} onClick={remove.run} />
    </span>
  )
}

// A tab of a tab list (the list itself is the caller's `role="tablist"` element).
export function Tab<const S extends string = never>({
  selected,
  icon: Icon,
  type = 'button',
  place,
  ref,
  children,
  ...rest
}: NativeButton &
  Placed<S> & {
    selected: boolean
    icon?: LucideIcon
    ref?: Ref<HTMLButtonElement>
    children: ReactNode
  }) {
  return (
    <button
      type={type}
      {...rest}
      ref={ref}
      role="tab"
      aria-selected={selected}
      {...tabKeys(selected, rest.tabIndex !== undefined || !!rest.onKeyDown)}
      {...look('nav.indicator')}
      className={placed('inline-flex', tabLook, place)}
    >
      {Icon && <Icon size={16} aria-hidden className="shrink-0" />}
      {children}
    </button>
  )
}

// Small, overlapping pictures with a single accessible name for the group.
export function AvatarStack<T>({
  people,
  keyOf,
  picture,
  label,
  limit = 3,
}: {
  people: readonly T[]
  keyOf: (person: T) => string
  picture: (person: T) => ReactNode
  label: Label
  limit?: 3 | 4 | 5
}) {
  if (!people.length) return null
  return (
    <span
      role="img"
      {...tooltipText(label)}
      aria-label={label}
      className="inline-flex shrink-0 items-center gap-1"
    >
      <span aria-hidden className="inline-flex items-center -space-x-1.5">
        {people.slice(0, limit).map(person => (
          <span
            key={keyOf(person)}
            className="inline-flex shrink-0 rounded-full ring-1 ring-surface-container-low"
          >
            {picture(person)}
          </span>
        ))}
      </span>
      {people.length > limit && (
        <span aria-hidden className="text-2xs font-medium text-on-surface-variant">
          +{people.length - limit}
        </span>
      )}
    </span>
  )
}

// Covers a secret (in streamer mode) until pressed.
export function Cover<const S extends string = never>({
  type = 'button',
  place,
  ref,
  children,
  ...rest
}: NativeButton & Placed<S> & { ref?: Ref<HTMLButtonElement>; children: ReactNode }) {
  return (
    <button type={type} {...rest} ref={ref} className={placed('flex', coverLook, place)}>
      <Eye size={16} aria-hidden className="shrink-0" />
      {children}
    </button>
  )
}

// The small capital heading over a group of settings or a list section. `action` sits at its end.
export function SectionHeading({
  children,
  action,
  as: Tag = 'h3',
  id,
}: {
  children: ReactNode
  action?: ReactNode
  as?: 'h2' | 'h3' | 'h4' | 'p'
  id?: string
}) {
  if (!action)
    return (
      <Tag id={id} className={sectionHeadingLook}>
        {children}
      </Tag>
    )
  return (
    <div className={`flex items-center gap-2 ${sectionHeadingLook}`}>
      <Tag id={id} className="min-w-0 flex-1 truncate">
        {children}
      </Tag>
      {action}
    </div>
  )
}

type Span = Omit<HTMLAttributes<HTMLSpanElement>, 'className' | 'style'>

// A count, on a small round badge.
export function Badge<const S extends string = never>({
  tone = 'danger',
  place,
  children,
  ...rest
}: Span & Placed<S> & { tone?: BadgeTone; children: ReactNode }) {
  return (
    <span {...rest} ref={plays('badge')} className={placed('inline-flex', badgeLook(tone), place)}>
      <span className={badgeLabelLook}>{children}</span>
    </span>
  )
}

// Keep a text label in one box, including interpolated counts. A supplied icon and
// label or a truncated name must remain direct flex items.
export function Pill<const S extends string = never>({
  tone = 'neutral',
  place,
  children,
  ...rest
}: Span & Placed<S> & { tone?: BadgeTone; children: ReactNode }) {
  return (
    <span {...rest} className={placed('inline-flex', pillLook(tone), place)}>
      {Children.toArray(children).some(isValidElement) ? (
        children
      ) : (
        <span className={badgeLabelLook}>{children}</span>
      )}
    </span>
  )
}

type Labelled<L extends string, T extends string> = {
  // Its name for screen readers and its tooltip; `tooltip` replaces the tooltip (see IconButton).
  label: Said<L>
  tooltip?: Said<T>
}

// A tile of the rail: a server, a folder, Home, an action. What it holds (a glyph, an avatar, an
// icon, its badges) are its children. `tint` carries the colors of a folder's own color.
export function Tile<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  tone = 'idle',
  tint,
  label,
  tooltip,
  pressed,
  type = 'button',
  place,
  ref,
  children,
  ...rest
}: NativeButton &
  Placed<S> &
  Labelled<L, T> & {
    tone?: TileTone
    tint?: CSSProperties
    pressed?: boolean
    ref?: Ref<HTMLButtonElement>
    children: ReactNode
  }) {
  return (
    <button
      type={type}
      {...rest}
      ref={ref}
      {...tooltipText(tooltip ?? label)}
      data-tip-side="right"
      aria-label={label}
      aria-pressed={pressed}
      style={tint}
      {...look('press', 'hover', 'nav.indicator')}
      className={placed('flex', tileLook(tone), place)}
    >
      {children}
    </button>
  )
}

// The small toggle over a group of rail tiles that folds the group: a chip with a letter, or an
// avatar (`chip={false}`).
export function RailToggle<const T extends string = never>({
  open,
  chip = true,
  tooltip,
  type = 'button',
  children,
  ...rest
}: NativeButton & { open: boolean; chip?: boolean; tooltip: Said<T>; children: ReactNode }) {
  return (
    <button
      type={type}
      {...rest}
      {...tooltipText(tooltip)}
      data-tip-side="right"
      aria-label={tooltip}
      aria-expanded={open}
      className={`flex ${railToggleLook(chip)}`}
    >
      {children}
    </button>
  )
}

// A row of the channel sidebar: a channel, a conversation, a section. `current` marks the open
// one (`pressed` for a row that toggles a panel), `dim` fades a muted one, and a `heading` folds
// the rows under it (`open`; `caps` sets it in spaced capitals).
export function SideRow<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  tone = 'plain',
  current = false,
  pressed,
  open,
  dim = false,
  caps = false,
  title,
  label,
  type = 'button',
  place,
  ref,
  children,
  ...rest
}: NativeButton &
  Placed<S> & {
    tone?: SideRowTone
    current?: boolean
    pressed?: boolean
    open?: boolean
    dim?: boolean
    caps?: boolean
    title?: Said<T>
    label?: Said<L>
    ref?: Ref<HTMLButtonElement>
    children: ReactNode
  }) {
  return (
    <button
      type={type}
      {...tooltipText(title)}
      {...rest}
      ref={ref}
      aria-label={label}
      aria-current={current ? 'page' : undefined}
      aria-pressed={pressed}
      aria-expanded={open}
      {...look('nav.indicator')}
      className={placed(
        'flex',
        `${sideRowButtonLook(tone, dim && !current && !pressed)}${caps ? ' tracking-wider uppercase' : ''}`,
        place
      )}
    >
      {children}
    </button>
  )
}

// A round control of a call. `pressed` makes it a toggle.
export function CallButton<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  icon: Icon,
  tone = 'idle',
  size = 'lg',
  label,
  tooltip,
  pressed,
  type = 'button',
  place,
  ref,
  ...rest
}: NativeButton &
  Placed<S> &
  Labelled<L, T> & {
    icon: LucideIcon
    tone?: CallTone
    size?: CallSize
    pressed?: boolean
    ref?: Ref<HTMLButtonElement>
  }) {
  return (
    <button
      type={type}
      {...rest}
      ref={ref}
      {...tooltipText(tooltip ?? label)}
      aria-label={label}
      aria-pressed={pressed}
      className={placed('flex', callButtonLook(tone, size), place)}
    >
      <Icon size={CALL_ICON[size]} aria-hidden />
    </button>
  )
}

// A card one can press. `column` stacks what it holds, centered; `pressed` and `current` show it
// chosen; `open` says it unfolds what follows it.
export function CardButton<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  tone = 'plain',
  pad = 'md',
  column = false,
  pressed,
  current,
  open,
  title,
  label,
  type = 'button',
  place,
  ref,
  children,
  ...rest
}: NativeButton &
  Placed<S> & {
    tone?: CardTone
    pad?: CardPad
    column?: boolean
    pressed?: boolean
    current?: boolean
    open?: boolean
    title?: Said<T>
    label?: Said<L>
    ref?: Ref<HTMLButtonElement>
    children: ReactNode
  }) {
  return (
    <button
      type={type}
      {...tooltipText(title)}
      {...rest}
      ref={ref}
      aria-label={label}
      aria-pressed={pressed}
      aria-current={current ? 'true' : undefined}
      aria-expanded={open}
      className={placed('flex', cardButtonLook(tone, pad, column), place)}
    >
      {children}
    </button>
  )
}

// A picture one can press: an image that opens, a covered image, an avatar. The picture is its
// child; `zoom` shows the pointer of something that opens larger.
export function MediaButton<
  const S extends string = never,
  const L extends string = never,
  const T extends string = never,
>({
  shape = 'card',
  zoom = false,
  title,
  label,
  type = 'button',
  place,
  ref,
  children,
  ...rest
}: NativeButton &
  Placed<S> & {
    shape?: MediaShape
    zoom?: boolean
    title?: Said<T>
    label?: Said<L>
    ref?: Ref<HTMLButtonElement>
    children: ReactNode
  }) {
  return (
    <button
      type={type}
      {...rest}
      ref={ref}
      title={title}
      aria-label={label}
      className={placed('block', mediaButtonLook(shape, zoom), place)}
    >
      {children}
    </button>
  )
}

export type PressableProps<S extends string> = NativeButton &
  Placed<S> & {
    inline?: boolean
    shape?: PressableShape
    title?: string
    label?: string
    ref?: Ref<HTMLButtonElement>
    children: ReactNode
  }

// A button with no look of its own around what it holds (a name, an avatar, a row of them): it
// adds the pointer and the focus ring (`shape`: around text, an avatar, or inside a list row's
// edge); `inline` flows in a line of text. What it holds keeps its own look.
export function Pressable<const S extends string = never>({
  inline = false,
  shape = 'text',
  type = 'button',
  title,
  label,
  place,
  ref,
  children,
  ...rest
}: PressableProps<S>) {
  return (
    <button
      type={type}
      {...rest}
      ref={ref}
      title={title}
      aria-label={label}
      className={placed(inline ? 'inline' : 'inline-flex', pressableLook(inline, shape), place)}
    >
      {children}
    </button>
  )
}

// A button with nothing to show that covers its positioned parent, so pressing the parent
// anywhere presses it. `labelledBy` names it by another element when it has no label of its own.
export function Hotspot<const L extends string = never, const T extends string = never>({
  label,
  labelledBy,
  tooltip,
  tint = false,
  pressed,
  type = 'button',
  ...rest
}: NativeButton &
  ({ label: Said<L>; labelledBy?: undefined } | { label?: undefined; labelledBy: string }) & {
    tooltip?: Said<T>
    tint?: boolean
    pressed?: boolean
  }) {
  return (
    <button
      type={type}
      {...rest}
      {...tooltipText(tooltip ?? label)}
      aria-label={label}
      aria-labelledby={labelledBy}
      aria-pressed={pressed}
      className={hotspotLook(tint)}
    />
  )
}

// A color to pick: a circle of that color with a check when it is the chosen one. `ink` is the
// check's color on it.
export function Swatch<const L extends string = never, const T extends string = never>({
  color,
  ink,
  on,
  label,
  tooltip,
  type = 'button',
  ...rest
}: NativeButton & Labelled<L, T> & { color: string; ink: string; on: boolean }) {
  return (
    <button
      type={type}
      {...rest}
      {...tooltipText(tooltip ?? label)}
      aria-label={label}
      aria-pressed={on}
      style={{ background: color, color: ink }}
      className={`flex ${swatchLook}`}
    >
      {on && <Check size={16} aria-hidden />}
    </button>
  )
}

// A switch as a row: its label (and a hint under it) with the switch at the end. `hintId` is the
// id the hint gets, for a caller that describes something else by it too.
export function SwitchRow<
  const L extends string = never,
  const T extends string = never,
  const H extends string = never,
>({
  checked,
  label,
  hint,
  hintId,
  title,
  'aria-describedby': describedBy,
  type = 'button',
  ...rest
}: NativeButton & {
  checked: boolean
  label: Said<L>
  hint?: Said<H>
  hintId?: string
  title?: Said<T>
}) {
  const generated = useId()
  const description = hint ? (hintId ?? generated) : undefined
  return (
    <button
      type={type}
      {...tooltipText(title)}
      {...rest}
      role="switch"
      aria-checked={checked}
      aria-label={label}
      aria-describedby={descriptions(describedBy, description)}
      className={`group/switch flex ${switchRowLook}`}
    >
      <RowText label={label} line={hint} lineId={description} layout="wrap" />
      <span aria-hidden {...look('toggle')} className={`flex ${switchTrackLook}`}>
        <span className={`flex ${switchThumbLook}`}>
          <Check size={12} strokeWidth={4} />
        </span>
      </span>
    </button>
  )
}

const descriptions = (existing?: string, added?: string) => {
  if (!added) return existing
  if (!existing) return added
  return [...new Set([...existing.split(/\s+/), added])].join(' ')
}

type ChoiceInput = Omit<
  InputHTMLAttributes<HTMLInputElement>,
  'type' | 'className' | 'style' | 'children' | 'checked' | 'onChange' | 'title' | 'onMouseDown'
> & {
  // Pressed anywhere on the row.
  onMouseDown?: MouseEventHandler<HTMLLabelElement>
}

type ChoiceRowProps<S extends string> = ChoiceInput &
  Placed<S> & {
    checked: boolean
    // What it says, and a line under that.
    label: ReactNode
    line?: ReactNode
    title?: string
  }

function ChoiceRow<const S extends string>({
  kind,
  label,
  line,
  title,
  place,
  onPick,
  onMouseDown,
  ...input
}: ChoiceRowProps<S> & { kind: 'radio' | 'checkbox'; onPick: (checked: boolean) => void }) {
  const id = useId()
  const labelId = line && !input['aria-label'] ? `${id}-label` : undefined
  const lineId = line ? `${id}-hint` : undefined
  return (
    <label
      {...tooltipText(title)}
      onMouseDown={onMouseDown}
      className={placed('flex', choiceRowLook, place)}
    >
      <span className={choiceBoxLook}>
        <input
          {...input}
          type={kind}
          aria-labelledby={input['aria-labelledby'] ?? labelId}
          aria-describedby={descriptions(input['aria-describedby'], lineId)}
          onChange={e => onPick(e.target.checked)}
          className={choiceInputLook}
        />
        <span
          aria-hidden
          data-choice-mark=""
          className={kind === 'radio' ? radioMarkLook : checkMarkLook}
        >
          {kind === 'radio' ? (
            <span className={radioDotLook} />
          ) : (
            <Check size={14} strokeWidth={3} />
          )}
        </span>
      </span>
      <RowText label={label} labelId={labelId} line={line} lineId={lineId} />
    </label>
  )
}

// One choice of a radio group as a row: its ring on the middle of the label's first line, the
// label and a line under it. The whole row picks it; `name` makes the group.
export function RadioRow<const S extends string = never>({
  onChange,
  ...rest
}: ChoiceRowProps<S> & { onChange: () => void }) {
  return <ChoiceRow {...rest} kind="radio" onPick={() => onChange()} />
}

// A check with its label as a row, like `RadioRow`: pressing the row turns it on or off.
export function CheckRow<const S extends string = never>({
  onChange,
  ...rest
}: ChoiceRowProps<S> & { onChange: (checked: boolean) => void }) {
  return <ChoiceRow {...rest} kind="checkbox" onPick={onChange} />
}

type Plain<T> = Omit<T, 'className' | 'style' | 'size' | 'width'>
type NativeField = Plain<InputHTMLAttributes<HTMLInputElement>>
type NativeSelect = Plain<SelectHTMLAttributes<HTMLSelectElement>>
type NativeArea = Plain<TextareaHTMLAttributes<HTMLTextAreaElement>>

// How a field is named: by its own label (shown above it unless `labelShown` is false), or by
// the label element around it (`named="outside"`).
type FieldName<L extends string> =
  | { label: Said<L>; labelShown?: boolean; named?: undefined }
  | { label?: undefined; labelShown?: undefined; named: 'outside' }

type FieldProps<L extends string, S extends string> = FieldName<L> & FieldShape & Placed<S>

// The browser opens its platform picker. Compact rows like the role editor use a square well.
export function ColorInput<const L extends string = never>({
  value,
  onChange,
  square = false,
  label,
  named,
  ...rest
}: Pick<NativeField, 'disabled' | 'onBlur' | 'title'> &
  ({ label: Said<L>; named?: undefined } | { label?: undefined; named: 'outside' }) & {
    value: string
    onChange: (color: string) => void
    square?: boolean
  }) {
  return (
    <input
      {...rest}
      type="color"
      aria-label={named === undefined ? label : undefined}
      value={value}
      onChange={e => onChange(e.currentTarget.value)}
      className={colorInputLook(square)}
    />
  )
}

// A field's own props apart from the native ones: its class and what is left for the element.
function fieldParts<P extends FieldShape & { place?: string }>(props: P, fillByDefault: boolean) {
  const shape: Record<string, unknown> = {}
  const rest: Record<string, unknown> = {}
  for (const [key, value] of Object.entries(props)) {
    if ((FIELD_SHAPE_KEYS as readonly string[]).includes(key)) shape[key] = value
    else if (key !== 'place') rest[key] = value
  }
  const look = fieldClassOf(shape as FieldShape, fillByDefault)
  return {
    className: props.place ? `${look} ${props.place}` : look,
    wrong: props.wrong === true,
    rest: rest as Omit<P, keyof FieldShape | 'place'>,
  }
}

function Labelled({
  label,
  shown,
  children,
}: {
  label: string | undefined
  shown: boolean
  children: ReactNode
}) {
  if (!shown || label === undefined) return children
  return (
    <label className="flex min-w-0 flex-col gap-1">
      <span className={fieldLabelLook}>{label}</span>
      {children}
    </label>
  )
}

// A one-line text field.
export function TextField<const L extends string = never, const S extends string = never>({
  label,
  labelShown = true,
  named,
  ref,
  ...props
}: NativeField & FieldProps<L, S> & { ref?: Ref<HTMLInputElement> }) {
  const { className, wrong, rest } = fieldParts(props, true)
  return (
    <Labelled label={label} shown={named === undefined && labelShown}>
      <input
        {...rest}
        ref={ref}
        aria-label={labelShown ? undefined : label}
        aria-invalid={wrong || undefined}
        className={className}
      />
    </Labelled>
  )
}

// A text field of several lines. `code` holds a code to copy or paste whole: fixed size, in the
// code face, breaking anywhere.
export function TextArea<const L extends string = never, const S extends string = never>({
  label,
  labelShown = true,
  named,
  code = false,
  resize,
  ref,
  ...props
}: NativeArea &
  FieldProps<L, S> & {
    code?: boolean
    // Whether the person can drag its size: not at all, or its height.
    resize?: 'none' | 'y'
    ref?: Ref<HTMLTextAreaElement>
  }) {
  const { className, wrong, rest } = fieldParts(props, true)
  const sized = resize === 'none' ? ' resize-none' : resize === 'y' ? ' resize-y' : ''
  return (
    <Labelled label={label} shown={named === undefined && labelShown}>
      <textarea
        {...rest}
        ref={ref}
        aria-label={labelShown ? undefined : label}
        aria-invalid={wrong || undefined}
        className={`${className}${sized}${code ? ` ${fieldCodeLook}` : ''}`}
      />
    </Labelled>
  )
}

// A choice of one among its `<option>` children.
export function Select<const L extends string = never, const S extends string = never>({
  label,
  labelShown = true,
  named,
  ref,
  children,
  ...props
}: NativeSelect & FieldProps<L, S> & { ref?: Ref<HTMLSelectElement>; children: ReactNode }) {
  const { className, wrong, rest } = fieldParts(props, false)
  return (
    <Labelled label={label} shown={named === undefined && labelShown}>
      <select
        {...rest}
        ref={ref}
        aria-label={labelShown ? undefined : label}
        aria-invalid={wrong || undefined}
        className={`${className} cursor-pointer`}
      >
        {children}
      </select>
    </Labelled>
  )
}

// A labelled range: the label, and `shown` (the value as read) at the other end, above the
// track. `hint` says more under it.
export function Slider<const L extends string = never, const H extends string = never>({
  label,
  shown,
  hint,
  value,
  min,
  max,
  step,
  disabled,
  onChange,
}: {
  label: Said<L>
  shown?: string
  hint?: Said<H>
  value: number
  min: number
  max: number
  step: number
  disabled?: boolean
  onChange: (value: number) => void
}) {
  const id = useId()
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5 text-sm">
        <label htmlFor={id} className="min-w-0 wrap-anywhere">
          {label}
        </label>
        {shown !== undefined && (
          <output
            htmlFor={id}
            className="ml-auto min-w-0 text-on-surface-variant tabular-nums wrap-anywhere"
          >
            {shown}
          </output>
        )}
      </div>
      <input
        id={id}
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        aria-valuetext={shown}
        aria-describedby={hint ? `${id}-hint` : undefined}
        onChange={e => onChange(Number(e.target.value))}
        className={sliderLook}
      />
      {hint && (
        <span id={`${id}-hint`} className="text-xs text-on-surface-variant">
          {hint}
        </span>
      )}
    </div>
  )
}

// The box that selects a row: ticked or not. `row` puts it beside a list row, on its first line.
export function Tick<const L extends string = never>({
  checked,
  label,
  row = false,
  compact = false,
  type = 'button',
  ...rest
}: NativeButton & { checked: boolean; label: Said<L>; row?: boolean; compact?: boolean }) {
  return (
    <button
      type={type}
      {...rest}
      role="checkbox"
      aria-checked={checked}
      aria-label={label}
      {...tooltipText(label)}
      className={`flex ${tickLook(row, compact)}`}
    >
      <span className={`flex ${tickBoxLook}`}>
        {checked && <Check size={14} strokeWidth={3} aria-hidden />}
      </span>
    </button>
  )
}

// A button of the window's title bar; its glyph is its child.
export function WindowButton<const L extends string = never>({
  kind,
  label,
  type = 'button',
  children,
  ...rest
}: NativeButton & { kind: WindowButtonKind; label: Said<L>; children: ReactNode }) {
  return (
    <button
      type={type}
      {...rest}
      {...tooltipText(label)}
      aria-label={label}
      className={`flex ${windowButtonLook(kind)}`}
    >
      {children}
    </button>
  )
}

// An emoji of the picker's grid (an option of its list box). `touch` is the larger one of the
// sheet.
export function EmojiCell<const L extends string = never>({
  label,
  touch = false,
  type = 'button',
  children,
  ...rest
}: NativeButton & { label: Said<L>; touch?: boolean; children: ReactNode }) {
  return (
    <button
      type={type}
      {...rest}
      role="option"
      tabIndex={-1}
      aria-selected={false}
      aria-label={label}
      className={`flex ${emojiCellLook(touch)}`}
    >
      <span className={touch ? undefined : 'transition-transform duration-100 hover:scale-110'}>
        {children}
      </span>
    </button>
  )
}

// A button an app puts under its message. `wide` is the closed face of its select menu.
export function AppButton<const T extends string = never>({
  style = 'plain',
  wide = false,
  pressed,
  title,
  type = 'button',
  ref,
  children,
  ...rest
}: NativeButton & {
  style?: AppButtonStyle
  wide?: boolean
  pressed?: boolean
  title?: Said<T>
  ref?: Ref<HTMLButtonElement>
  children: ReactNode
}) {
  return (
    <button
      type={type}
      {...rest}
      ref={ref}
      title={title}
      aria-pressed={pressed}
      className={`flex ${appButtonStyleLook(style, wide)}`}
    >
      {children}
    </button>
  )
}

// One of the three states of a permission, in a frame with the other two.
export function TriButton<const L extends string = never, const T extends string = never>({
  icon: Icon,
  tone,
  on,
  label,
  tooltip,
  type = 'button',
  ...rest
}: NativeButton & Labelled<L, T> & { icon: LucideIcon; tone: TriTone; on: boolean }) {
  return (
    <button
      type={type}
      {...rest}
      {...tooltipText(tooltip ?? label)}
      aria-label={label}
      aria-pressed={on}
      className={`flex ${triLook(tone)}`}
    >
      <Icon size={14} aria-hidden />
    </button>
  )
}

// An option of a poll one can vote for; what it shows (its bar, text and count) are its children.
export function PollChoice({
  chosen,
  type = 'button',
  children,
  ...rest
}: NativeButton & { chosen: boolean; children: ReactNode }) {
  return (
    <button type={type} {...rest} aria-pressed={chosen} className={pollChoiceLook}>
      {children}
    </button>
  )
}
