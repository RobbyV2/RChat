import {
  createElement,
  type AllHTMLAttributes,
  type CSSProperties,
  type ReactNode,
  type Ref,
} from 'react'
import { placed, type LayoutPlace, type Look } from '../../lib/controls'
import {
  dockLook,
  firstLineLook,
  gridLook,
  liftLook,
  navigationListLook,
  rowLook,
  stackLook,
  surfaceLook,
  typeLook,
  type BoxInk,
  type BoxText,
  type Breakpoint,
  type Elevation,
  type GridColumns,
  type Justify,
  type LiftBy,
  type RowAlign,
  type Space,
  type StackAlign,
  type SurfaceBorder,
  type SurfaceInset,
  type SurfaceRadius,
  type SurfaceSafe,
  type SurfaceTone,
} from '../../lib/layout'
import { still } from '../../lib/motion/play'

// The boxes every screen is laid out with. Their spacing and alignment come only from their props
// (the scale and choices of `lib/layout.ts`); they take no class names or styles, so a screen
// cannot add space of its own. `place` puts a box in its parent (see `LayoutPlace`); `text` and
// `ink` set the type step and color its text inherits; `look` takes the classes that are neither
// (a color, a border, a size, a state), and no spacing (see `Look`).

type Tag =
  | 'div'
  | 'section'
  | 'article'
  | 'header'
  | 'footer'
  | 'nav'
  | 'aside'
  | 'main'
  | 'ul'
  | 'ol'
  | 'li'
  | 'dl'
  | 'form'
  | 'fieldset'
  | 'label'
  | 'span'
  | 'p'
  | 'h1'
  | 'h2'
  | 'h3'
  | 'h4'
  | 'legend'
  | 'summary'
  | 'dt'
  | 'dd'
  | 'time'
  | 'figure'
  | 'blockquote'
  | 'kbd'
  | 'code'
  | 'pre'
  | 'a'

// Where and how large a measured box is (a popover placed by script, a grid whose columns are
// counted): position and size only, never space inside or around it.
export type BoxAt = Pick<
  CSSProperties,
  | 'top'
  | 'right'
  | 'bottom'
  | 'left'
  | 'width'
  | 'height'
  | 'minWidth'
  | 'maxWidth'
  | 'maxHeight'
  | 'transform'
  | 'gridTemplateColumns'
  | 'contentVisibility'
  | 'containIntrinsicHeight'
>

type Box<S extends string, L extends string> = Omit<
  AllHTMLAttributes<HTMLElement>,
  'className' | 'style' | 'as' | 'wrap' | 'cols'
> & {
  as?: Tag
  place?: LayoutPlace<S>
  at?: BoxAt
  look?: Look<L>
  text?: BoxText
  ink?: BoxInk
  ref?: Ref<HTMLElement>
  children?: ReactNode
}

function render<S extends string, L extends string>(
  display: string,
  box: string,
  { as = 'div', place, at, look, text, ink, ...rest }: Box<S, L>
) {
  const own = [box, typeLook(text, ink), look].filter(Boolean).join(' ')
  return createElement(as, { ...rest, style: at, className: placed(display, own, place) })
}

// Children one under the other, `gap` apart; `divided` draws a line between them; `rowFrom`
// puts them side by side, centered, from that width on, `rowGap` apart (`gap` unless given).
export function Stack<const S extends string = never, const L extends string = never>({
  gap,
  align,
  justify,
  divided,
  rowFrom,
  rowGap,
  ...box
}: Box<S, L> & {
  gap: Space
  align?: StackAlign
  justify?: Justify
  divided?: boolean
  rowFrom?: Breakpoint
  rowGap?: Space
}) {
  return render('flex', stackLook(gap, align, justify, divided, rowFrom, rowGap), box)
}

// A column of navigation targets. Keep the gap outside the hit boxes and drag measurements.
// Windowed lists with measured offsets own their spacing separately.
export function NavigationList<const S extends string = never, const L extends string = never>({
  pad = 'none',
  ...box
}: Box<S, L> & { pad?: Space }) {
  return render('flex', navigationListLook(pad), box)
}

// Children side by side on one line (center, or text baseline), `gap` apart; `wrap` continues a
// full line under itself, `lineGap` below it (`gap` unless given).
export function Row<const S extends string = never, const L extends string = never>({
  gap,
  align,
  justify,
  wrap,
  lineGap,
  ...box
}: Box<S, L> & {
  gap: Space
  align?: RowAlign
  justify?: Justify
  wrap?: boolean
  lineGap?: Space
}) {
  return render('flex', rowLook(gap, align, justify, wrap, lineGap), box)
}

// A card: a surface padded by `pad` on every side (`inset="bar"` for a header or toolbar line),
// its children a column `gap` apart. `fit` makes it as wide as its content (an image, a code), so
// nothing leaves empty space beside it. `tone="plain"` pads without a surface of its own;
// `border="bottom"` (or `top`) lines one edge, as a panel's header or footer. A `row` surface lays
// its children side by side, centered; `elevation` lifts it (a popover); a `safe` one at the
// lower edge of the screen keeps its content above the home indicator.
export function Surface<const S extends string = never, const L extends string = never>({
  pad,
  gap = 'none',
  elevation = 0,
  tone = elevation ? 'high' : 'panel',
  radius = 'xl',
  border = false,
  inset = 'even',
  fit = false,
  row = false,
  align = row ? 'center' : 'stretch',
  justify,
  safe = false,
  ...box
}: Box<S, L> & {
  pad: Space
  gap?: Space
  tone?: SurfaceTone
  radius?: SurfaceRadius
  border?: SurfaceBorder
  inset?: SurfaceInset
  fit?: boolean
  row?: boolean
  align?: StackAlign
  elevation?: Elevation
  justify?: Justify
  safe?: SurfaceSafe
}) {
  return render(
    'flex',
    surfaceLook({
      pad,
      gap,
      tone,
      radius,
      border,
      inset,
      fit,
      align,
      row,
      elevation,
      justify,
      safe,
    }),
    box
  )
}

// Room around some content without a surface of its own: a `Surface` with no tone and no round
// corners (the padded body of a panel, a line of a list).
export function Inset<const S extends string = never, const L extends string = never>(
  props: Omit<Parameters<typeof Surface<S, L>>[0], 'tone' | 'radius'>
) {
  return <Surface<S, L> {...props} tone="plain" radius="none" />
}

// Equal columns, `gap` apart (rows `lineGap` apart when given).
export function Grid<const S extends string = never, const L extends string = never>({
  cols,
  gap,
  align,
  lineGap,
  ...box
}: Box<S, L> & { cols: GridColumns; gap: Space; align?: RowAlign; lineGap?: Space }) {
  return render('grid', gridLook(cols, gap, align, lineGap), box)
}

// An action group adapts to its pane, including in a narrow desktop sidebar.
// Keep the same track height when labels wrap or a capability is unavailable.
export function ActionGrid({
  children,
  label,
  mixedTones = false,
}: {
  children: ReactNode
  label: string
  mixedTones?: boolean
}) {
  return (
    <div className="action-grid" role="group" aria-label={label}>
      <Grid cols={1} gap="sm" data-action-grid={mixedTones ? 'mixed' : 'equal'}>
        {children}
      </Grid>
    </div>
  )
}

// The box of an icon beside text in a `Row align="start"`: one text line high, so the icon sits
// on the middle of the first line however many lines the text takes.
export function FirstLine({ children }: { children: ReactNode }) {
  return <span className={`flex ${firstLineLook}`}>{children}</span>
}

// The label and supporting text in a control or settings row share an edge and stay closer
// together than the next control. Only the primary line can be ellipsized.
export function RowText({
  label,
  line,
  labelId,
  lineId,
  truncate = false,
  htmlFor,
  layout = 'row',
}: {
  label: ReactNode
  line?: ReactNode
  labelId?: string
  lineId?: string
  truncate?: boolean
  htmlFor?: string
  // A lone label takes only its height. A wrapping row needs enough room to
  // read the label before its trailing control moves below.
  layout?: 'row' | 'wrap' | 'column'
}) {
  return (
    <Stack
      as={htmlFor === undefined ? 'span' : 'label'}
      htmlFor={htmlFor}
      gap="3xs"
      place={
        layout === 'wrap'
          ? 'min-w-0 max-w-full grow basis-40'
          : layout === 'column'
            ? 'min-w-0'
            : 'min-w-0 flex-1'
      }
      look="wrap-anywhere"
    >
      <span id={labelId} className={truncate ? 'truncate' : undefined}>
        {label}
      </span>
      {line != null && line !== false && (
        <span id={lineId} className="text-xs text-on-surface-variant">
          {line}
        </span>
      )}
    </Stack>
  )
}

// The place of a bar at the bottom of a pane (the composer, or what stands in for it): inset from
// the sides and above the home indicator, or the keyboard while it is open. What it holds is a
// column, `gap` apart.
export function Dock({
  gap = 'none',
  children,
  ...rest
}: Omit<AllHTMLAttributes<HTMLDivElement>, 'className' | 'style'> & {
  gap?: Space
  children: ReactNode
}) {
  return (
    <div {...rest} {...still} data-app-dock className={`flex ${dockLook(gap)}`}>
      {children}
    </div>
  )
}

// Pulls its content up over what is above it (an avatar over a banner).
export function Lift({ by, children }: { by: LiftBy; children: ReactNode }) {
  return <div className={liftLook(by)}>{children}</div>
}
