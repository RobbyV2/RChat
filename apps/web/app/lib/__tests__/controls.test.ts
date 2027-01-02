import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import {
  appButtonStyleLook,
  badgeLook,
  buttonLook,
  callButtonLook,
  cardButtonLook,
  checkMarkLook,
  chipLook,
  choiceBoxLook,
  choiceRowLook,
  coverLook,
  fieldEdge,
  fieldLook,
  iconButtonLook,
  linkLook,
  pillLook,
  placed,
  radioMarkLook,
  rowLook,
  sideRowButtonLook,
  switchRowLook,
  tabLook,
  tickLook,
  tileLook,
  triLook,
  type ButtonSize,
  type ButtonVariant,
  type IconButtonSize,
  type IconButtonTone,
  type Look,
  type Place,
} from '../controls'

const VARIANTS: ButtonVariant[] = [
  'filled',
  'tonal',
  'text',
  'danger',
  'filled-danger',
  'accept',
  'inverse',
  'inherit',
]
const SIZES: ButtonSize[] = ['sm', 'md']
const TONES: IconButtonTone[] = [
  'plain',
  'inherit',
  'primary',
  'danger',
  'error',
  'tonal',
  'raised',
  'banner',
  'filled',
  'filled-danger',
  'overlay',
]
const ICON_SIZES: IconButtonSize[] = ['xs', 'sm', 'md', 'lg', 'xl']

const classes = (s: string) => s.split(/\s+/).filter(Boolean)

const has = (look: string, ...wanted: string[]) => {
  const c = classes(look)
  expect(wanted.filter(w => !c.includes(w))).toEqual([])
}

describe('button looks', () => {
  test('every button is at least 44 px on a coarse pointer and keeps its size with a mouse', () => {
    for (const v of VARIANTS)
      for (const s of SIZES) {
        const c = classes(buttonLook(v, s))
        expect(c).toContain('app-target')
        expect(c.filter(x => /^(min-)?[hw]-|^size-/.test(x))).toEqual([])
      }
  })

  test('labelled buttons are 24 and 28 px high with a mouse', () => {
    has(buttonLook('text', 'sm'), 'px-2', 'py-0.5')
    has(buttonLook('text', 'md'), 'px-2', 'py-1')
  })

  test('every button shows focus and a disabled state', () => {
    for (const v of VARIANTS)
      has(buttonLook(v, 'md'), 'focus-visible:outline-2', 'disabled:opacity-65')
  })

  test('hover never lights up a disabled control or covers a chosen one', () => {
    const looks = [
      ...VARIANTS.flatMap(v => SIZES.map(s => buttonLook(v, s))),
      ...TONES.flatMap(t => ICON_SIZES.map(s => iconButtonLook(t, s))),
      rowLook('plain'),
      rowLook('muted'),
      rowLook('plain', 'card'),
      rowLook('plain', 'menu'),
      chipLook(false),
      chipLook(false, 'reaction'),
      tabLook,
      coverLook,
      linkLook('muted'),
      tileLook('idle'),
      tileLook('add'),
      tileLook('p2p'),
      sideRowButtonLook('plain'),
      sideRowButtonLook('heading'),
      callButtonLook('idle', 'lg'),
      callButtonLook('quiet', 'sm'),
      cardButtonLook('low', 'md', false),
      cardButtonLook('p2p', 'lg', false),
      switchRowLook,
      appButtonStyleLook('plain', false),
      triLook('allow'),
    ]
    for (const look of looks)
      expect(classes(look).filter(c => c.startsWith('hover:') || c.includes(':hover:'))).toEqual([])
    const css = readFileSync(fileURLToPath(new URL('../../globals.css', import.meta.url)), 'utf8')
    const idle = /@custom-variant hover-idle \{[^]*?\n\}/.exec(css)?.[0] ?? ''
    expect(css).toContain("@custom-variant expanded (&[aria-expanded='true'][aria-haspopup]);")
    for (const state of [
      ':disabled',
      "[aria-pressed='true']",
      "[aria-current='true']",
      "[aria-current='page']",
      "[aria-selected='true']",
      "[aria-disabled='true']",
      "[aria-checked='true']",
      "[aria-expanded='true'][aria-haspopup]",
      '(pointer: fine)',
    ])
      expect(idle).toContain(state)
  })

  test('each variant has its own colors', () => {
    const looks = new Set(VARIANTS.map(v => buttonLook(v, 'sm')))
    expect(looks.size).toBe(VARIANTS.length)
    has(buttonLook('filled-danger', 'md'), 'bg-error', 'text-on-error')
  })
})

describe('icon button looks', () => {
  test('every size is a fixed square that grows to 44 px on a coarse pointer', () => {
    const box = { xs: 'size-5', sm: 'size-7', md: 'size-8', lg: 'size-9', xl: 'size-11' }
    for (const t of TONES)
      for (const s of ICON_SIZES) {
        const c = classes(iconButtonLook(t, s))
        expect(c).toContain(box[s])
        expect(c).toContain('app-target')
        expect(c).toContain('shrink-0')
      }
  })

  test('a remove button reserves a whole tap target inside a chip', () => {
    has(iconButtonLook('plain', 'xs'), 'size-5', 'app-target')
    expect(iconButtonLook('plain', 'xs')).not.toContain('pointer-coarse:-m')
  })

  test('pressed and open states follow the ARIA attributes', () => {
    has(
      iconButtonLook('plain', 'md'),
      'pressed:bg-secondary-container',
      'pressed:text-on-secondary-container',
      'expanded:bg-on-surface/8'
    )
  })

  test('the shape is round unless asked to be square', () => {
    expect(classes(iconButtonLook('plain', 'md'))).toContain('rounded-full')
    expect(classes(iconButtonLook('plain', 'md', 'square'))).toContain('rounded-lg')
  })
})

describe('rows, chips, badges', () => {
  test('a row marks the open one through aria-current and is 44 px on a coarse pointer', () => {
    has(
      rowLook('plain'),
      'current:bg-secondary-container',
      'selected:bg-secondary-container',
      'app-target',
      'text-on-surface'
    )
    expect(classes(rowLook('danger'))).toContain('text-error')
    expect(classes(rowLook('primary'))).toContain('text-primary')
  })

  test('a chip is 44 px on a coarse pointer and shows the chosen one filled', () => {
    expect(classes(chipLook(false))).toContain('app-target')
    expect(classes(chipLook(true))).toContain('bg-secondary-container')
    expect(classes(chipLook(false))).toContain('edge-outline')
  })

  test('the hit area around a reaction is clear and the selected count has emphasis', () => {
    for (const chosen of [false, true]) {
      const look = chipLook(chosen, 'reaction')
      has(look, 'app-target', 'items-center', 'focus-visible:outline-primary')
      expect(classes(look).filter(c => /^(bg-|edge-|border|shadow|ring-)/.test(c))).toEqual([])
    }
    has(chipLook(true, 'reaction'), 'text-primary', 'font-semibold')
    has(chipLook(false, 'reaction'), 'hover-idle:text-on-surface')
  })

  test('badges and pills take their size from the type scale', () => {
    has(badgeLook('danger'), 'text-2xs', 'bg-danger')
    has(pillLook('tertiary'), 'text-2xs', 'bg-tertiary-container')
  })

  test('no look uses an arbitrary text size', () => {
    const all = [
      ...VARIANTS.flatMap(v => SIZES.map(s => buttonLook(v, s))),
      ...TONES.flatMap(t => ICON_SIZES.map(s => iconButtonLook(t, s))),
      rowLook('plain'),
      chipLook(true),
      badgeLook('primary'),
      pillLook('neutral'),
    ]
    for (const look of all) expect(look.includes('text-[')).toBe(false)
  })
})

describe('the other controls', () => {
  test('each shows focus', () => {
    for (const look of [
      linkLook(),
      tileLook('idle'),
      sideRowButtonLook('plain'),
      sideRowButtonLook('heading'),
      callButtonLook('idle', 'lg'),
      cardButtonLook('plain', 'md', false),
      switchRowLook,
      appButtonStyleLook('plain', false),
      triLook('deny'),
      chipLook(false, 'reaction'),
    ])
      has(look, 'focus-visible:outline-2', 'focus-visible:outline-primary')
  })

  test('each reaches 44 px on a coarse pointer', () => {
    const css = readFileSync(fileURLToPath(new URL('../../globals.css', import.meta.url)), 'utf8')
    expect(css).toContain('--app-touch-size: max(44px, 2.75rem)')
    for (const axis of ['inline', 'block']) {
      const declarations = new RegExp(
        '\\.app-target,[^{]+\\{[^}]*min-' + axis + '-size: var\\(--app-touch-size\\)'
      )
      expect(declarations.test(css)).toBe(true)
    }
    for (const variant of ['plain', 'card', 'menu', 'menu-touch'] as const)
      has(rowLook('plain', variant), 'app-target', '-outline-offset-2')
    has(tileLook('idle'), 'size-12', 'app-target')
    has(sideRowButtonLook('plain'), 'app-target')
    has(sideRowButtonLook('heading'), 'app-target')
    has(callButtonLook('idle', 'sm'), 'app-target')
    has(callButtonLook('idle', 'md'), 'app-target')
    has(callButtonLook('idle', 'lg'), 'size-11')
    has(callButtonLook('idle', 'bar'), 'app-target')
    has(cardButtonLook('plain', 'sm', true), 'app-target')
    has(switchRowLook, 'app-target')
    has(appButtonStyleLook('primary', true), 'app-target', 'py-1')
    has(triLook('neutral'), 'app-target')
    has(chipLook(true, 'reaction'), 'app-target')
    has(linkLook('error'), 'app-target')
  })

  test('a chosen row, tile or card is filled through its ARIA state', () => {
    has(
      sideRowButtonLook('plain'),
      'current:bg-secondary-container',
      'pressed:bg-secondary-container'
    )
    has(cardButtonLook('low', 'md', true), 'pressed:bg-secondary-container')
    has(rowLook('plain', 'menu'), 'selected:bg-secondary-container')
    has(iconButtonLook('plain', 'lg'), 'checked:bg-secondary-container')
    expect(classes(rowLook('plain', 'menu'))).not.toContain('checked:bg-secondary-container')
    has(tileLook('active'), 'bg-primary', 'text-on-primary')
  })

  test('a muted sidebar row quiets the text without fading badges or focus', () => {
    expect(classes(sideRowButtonLook('plain', true))).toContain('app-muted')
    expect(classes(sideRowButtonLook('plain'))).not.toContain('app-muted')
    expect(sideRowButtonLook('plain', true)).not.toContain('opacity-')
  })
})

describe('placement', () => {
  test('the placement follows the look', () => {
    expect(placed('inline-flex', 'rounded-full', 'ml-auto shrink-0')).toBe(
      'inline-flex rounded-full ml-auto shrink-0'
    )
    expect(placed('inline-flex', 'rounded-full')).toBe('inline-flex rounded-full')
  })

  test("a placement that sets the display or the position replaces the control's own", () => {
    expect(placed('inline-flex relative', 'look', 'hidden md:inline-flex')).toBe(
      'relative look hidden md:inline-flex'
    )
    expect(placed('inline-flex relative', 'look', 'absolute top-2 right-2')).toBe(
      'inline-flex look absolute top-2 right-2'
    )
    expect(placed('flex', 'look', 'md:hidden')).toBe('flex look md:hidden')
    const hidden = placed('flex', sideRowButtonLook('plain'), 'hidden md:flex')
    expect(classes(hidden)).not.toContain('flex')
    has(hidden, 'hidden', 'md:flex')
  })

  test('a look takes any class but spacing, flow and arbitrary values', () => {
    const look = <S extends string>(s: Look<S>) => s
    look('text-sm font-medium text-on-surface-variant truncate')
    look('border-primary hover:bg-on-surface/8 w-72 data-[flash]:bg-primary')
    const on = Math.random() > 2
    look(on ? 'text-primary' : 'text-on-surface')
    // @ts-expect-error: padding comes from the box
    look('text-sm px-3')
    // @ts-expect-error: a margin comes from the parent's gap
    look('mt-1')
    // @ts-expect-error: also behind a variant
    look('md:gap-2')
    // @ts-expect-error: an arbitrary value is off the scales
    look('w-[13rem]')
    // @ts-expect-error: how the children line up is the box's own choice
    look('items-start')
    const computed: string = 'text-sm'
    // @ts-expect-error: a computed string cannot be checked
    look(computed)
  })

  test('only layout classes type check as a placement', () => {
    const place = <S extends string>(s: Place<S>) => s
    place('ml-auto shrink-0')
    place('absolute top-1.5 right-1.5 md:opacity-0 md:group-hover/cat:opacity-100')
    place('hidden md:inline-flex self-start')
    // @ts-expect-error: a color is a look
    place('ml-auto bg-primary')
    // @ts-expect-error: padding is a look
    place('px-3')
    // @ts-expect-error: a hover color is a look
    place('hover:text-error')
    // @ts-expect-error: a text size is a look
    place('text-xs')
    // @ts-expect-error: a fixed size is a look
    place('size-11')
    // @ts-expect-error: a ring is a look, though it starts like an edge
    place('inset-ring-2')
    // @ts-expect-error: an arbitrary variant can reach into the children
    place('[&_svg]:hidden')
    // @ts-expect-error: layers come from the layer tokens
    place('z-50')
    place('z-top md:group-hover/cat:opacity-100 top-1/2 -translate-y-1/2')
    // @ts-expect-error: the space around a control comes from its parent's gap
    place('ml-2')
    // @ts-expect-error: also as a nudge on a coarse pointer
    place('pointer-coarse:-mr-2.5')
    const computed: string = 'ml-auto'
    // @ts-expect-error: a computed string is not checked, so it is refused
    place(computed)
    expect(place('w-full')).toBe('w-full')
  })
})

test('icon button targets leave the gaps beside them clear', () => {
  for (const size of ICON_SIZES) expect(iconButtonLook('plain', size)).not.toContain('-mx-')
})

// The steps of the spacing scale as Tailwind numbers (quarter rems): 2, 4, 6, 8, 12, 16, 24, 32
// and 48 px.
const SCALE_STEPS = ['0', '0.5', '1', '1.5', '2', '3', '4', '6', '8', '12']
// The top of a dialog under its grip, and a seat's indent under its channel's icon.
const OFF_SCALE = ['pt-5', 'ml-7']

test('the padding, margins and gaps the controls set are steps of the spacing scale', () => {
  const read = (path: string) => readFileSync(fileURLToPath(new URL(path, import.meta.url)), 'utf8')
  const source = ['../controls.ts', '../../components/controls.tsx', '../../components/ui.tsx']
    .map(read)
    .join('\n')
  const words = source.match(
    /(?<![\w-])-?(?:p|px|py|pt|pb|pl|pr|m|mx|my|mt|mb|ml|mr|gap|gap-x|gap-y|space-x|space-y)-(?:\[[^\]]*\]|[0-9.]+)(?![\w.-])/g
  )
  expect(words?.length ?? 0).toBeGreaterThan(50)
  const off = [...new Set(words)].filter(
    w =>
      !OFF_SCALE.includes(w) &&
      !w.includes('var(--space-') &&
      !SCALE_STEPS.includes(w.replace(/^.*-/, ''))
  )
  expect(off).toEqual([])
})

describe('edges', () => {
  const css = readFileSync(fileURLToPath(new URL('../../globals.css', import.meta.url)), 'utf8')

  test('an edge is one stable 1px border', () => {
    const rule = /@utility edge-\* \{([^}]*)\}/.exec(css)?.[1] ?? ''
    expect(rule).toContain('border-width: 1px;')
    expect(rule).toContain('border-color: --value(--color-*);')
    expect(rule).not.toContain('--tw-ring-shadow')
  })

  test('outlined chips and fields draw their outline as an edge', () => {
    has(chipLook(false), 'edge-outline')
    has(fieldLook, 'app-field', 'edge-outline', 'focus-visible:edge-primary')
    expect(classes(fieldLook)).not.toContain('bg-transparent')
    has(fieldEdge(true), 'edge-error')
    expect(classes(fieldLook)).not.toContain('border')
  })
})

describe('radio and check rows', () => {
  test('the mark sits in a box one line of the label high, inset like a switch row', () => {
    has(choiceBoxLook, 'h-lh', 'items-center')
    has(choiceRowLook, 'items-start', 'px-(--space-md)', 'py-(--space-sm)')
    has(switchRowLook, 'px-(--space-md)', 'py-(--space-sm)')
    has(choiceRowLook, 'pointer-coarse:py-(--space-md)')
  })

  test('the mark shows the state of the control under it and its focus ring', () => {
    for (const mark of [radioMarkLook, checkMarkLook])
      has(
        mark,
        'pointer-events-none',
        'peer-checked:border-primary',
        'peer-focus-visible:outline-2'
      )
    has(radioMarkLook, 'rounded-full')
    has(checkMarkLook, 'peer-checked:bg-primary')
  })
})

test('a tick beside a list row sits on its first line and stays 44 px high', () => {
  has(tickLook(), 'p-3')
  has(tickLook(true), 'px-3', 'pt-2', 'pb-4')
})
