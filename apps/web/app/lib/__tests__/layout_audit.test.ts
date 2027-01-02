import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { SPACES } from '../layout'
import {
  HEADING_ROOM_PX,
  SCALE_PX,
  auditIssues,
  describeAudit,
  type AuditNode,
  lines,
} from '../layout_audit'

const css = readFileSync(fileURLToPath(new URL('../../globals.css', import.meta.url)), 'utf8')

const node = (o: Partial<AuditNode>): AuditNode => ({
  label: 'div',
  surface: false,
  padding: { top: 0, right: 0, bottom: 0, left: 0 },
  gap: null,
  centers: null,
  ...o,
})

test('the audit scale is the spacing tokens, in pixels', () => {
  const tokens = SPACES.filter(s => s !== 'none').map(
    s => Number(new RegExp(`--space-${s}: ([0-9.]+)rem;`).exec(css)?.[1]) * 16
  )
  expect([0, ...tokens]).toEqual([...SCALE_PX])
})

test('zoom scales spacing and group heading room, while tap targets keep their physical minimum', () => {
  const issues = auditIssues(
    [
      node({ gap: { row: 64, column: 12 } }),
      node({ gap: { row: 20, column: 24 } }),
      node({ heading: { above: 16, below: 8 } }),
      node({ target: { width: 44, height: 44 } }),
    ],
    0.5,
    2
  )
  expect(issues.map(i => i.kind)).toEqual(['off-scale-gap', 'flush-heading'])
})

test('a surface padded more at one side than the other is uneven; a bar is not', () => {
  const card = node({ surface: true, padding: { top: 12, right: 16, bottom: 12, left: 8 } })
  expect(auditIssues([card]).map(i => i.kind)).toEqual(['uneven'])
  const bar = node({ surface: true, padding: { top: 12, right: 16, bottom: 12, left: 16 } })
  expect(auditIssues([bar])).toEqual([])
  const box = node({ padding: { top: 0, right: 16, bottom: 4, left: 3 } })
  expect(auditIssues([box])).toEqual([])
})

test('padding and gaps off the scale are found once per value', () => {
  const issues = auditIssues([
    node({ surface: true, padding: { top: 10, right: 10, bottom: 10, left: 10 } }),
    node({ gap: { row: 20, column: 20 } }),
    node({ gap: { row: 8, column: 12 } }),
  ])
  expect(issues.map(describeAudit)).toEqual([
    'div has padding 10px, off the spacing scale',
    'div has a gap of 20px, off the spacing scale',
  ])
})

test('a centered row whose children do not share one center line is misaligned', () => {
  expect(auditIssues([node({ centers: [20, 20.5, 19.8] })])).toEqual([])
  const [issue] = auditIssues([node({ label: 'header', centers: [20, 24] })])
  expect(describeAudit(issue)).toBe('header has children 4px off one center line')
})

test('a row that wraps is checked line by line', () => {
  const two = [
    { top: 0, bottom: 32 },
    { top: 4, bottom: 28 },
    { top: 40, bottom: 72 },
  ]
  expect(lines(two).map(line => line.length)).toEqual([2, 1])
  expect(auditIssues([node({ wrapped: two })])).toEqual([])
  const [issue] = auditIssues([
    node({
      label: 'chips',
      wrapped: [
        { top: 0, bottom: 32 },
        { top: 10, bottom: 30 },
        { top: 40, bottom: 72 },
      ],
    }),
  ])
  expect(issue).toEqual({ kind: 'misaligned', label: 'chips', spread: 4 })
})

test('actions across grid rows match in shape, size and icons, with room for state colors', () => {
  const action = {
    top: 0,
    bottom: 44,
    radius: '22px',
    size: '14px 4px 8px',
    icon: true,
    tone: 'blue',
  }
  const second = { ...action, top: 52, bottom: 96 }
  const audit = (change: Partial<NonNullable<AuditNode['actions']>[number]>) =>
    auditIssues([node({ actions: [action, { ...second, ...change }] })]).map(describeAudit)
  expect(audit({ tone: null })).toEqual([])
  expect(
    audit({ radius: '0', size: '12px 4px 8px', icon: false, tone: 'green', bottom: 90 })
  ).toEqual(
    ['radius', 'size', 'icon', 'tone', 'height'].map(key => 'div has inconsistent action ' + key)
  )
  expect(audit({ top: 4, bottom: 48 })).toEqual(['div has children 4px off one center line'])
})

test('a group heading needs more room above it than under it, and at least the least room', () => {
  const heading = (above: number, below: number | null) =>
    auditIssues([node({ label: 'h2 "ALL SERVERS"', heading: { above, below } })])
  expect(heading(24, 8)).toEqual([])
  expect(heading(16, null)).toEqual([])
  expect(heading(0, 8).map(describeAudit)).toEqual([
    'h2 "ALL SERVERS" is a group heading 0px under the block above it',
  ])
  expect(heading(8, 8).map(i => i.kind)).toEqual(['flush-heading'])
  expect(heading(16, 16).map(i => i.kind)).toEqual(['flush-heading'])
  expect(heading(HEADING_ROOM_PX - 2, null).map(i => i.kind)).toEqual(['flush-heading'])
})

test('a radio or check off the middle of its first line is found, either way', () => {
  expect(auditIssues([node({ mark: { offset: 0.8 } })])).toEqual([])
  expect(auditIssues([node({ mark: { offset: -1.4 } })])).toEqual([])
  const [up] = auditIssues([node({ label: 'label "Full address"', mark: { offset: -3 } })])
  expect(describeAudit(up)).toBe(
    'label "Full address" has its control 3px above the middle of its first line'
  )
  const [down] = auditIssues([node({ label: 'label', mark: { offset: 2.5 } })])
  expect(down).toEqual({ kind: 'off-first-line', label: 'label', offset: 2.5 })
})

test('a native select needs its own opaque face in the app scheme even on a legible page', () => {
  const field: NonNullable<AuditNode['field']> = {
    ink: [230, 224, 233],
    paper: [43, 41, 48],
  }
  const face = (opaque: boolean, scheme: string) =>
    auditIssues([node({ field: { ...field, select: { opaque, scheme, expected: 'dark' } } })])
  expect(face(true, 'dark')).toEqual([])
  for (const issues of [face(false, 'dark'), face(true, 'normal'), face(true, 'light')])
    expect(issues.map(i => i.kind)).toEqual(['select-surface'])
})

test('a field needs readable text on its painted background in either theme', () => {
  const field = (lightText: boolean, lightFace: boolean) =>
    auditIssues([
      node({
        label: 'select',
        field: {
          ink: lightText ? [230, 224, 233] : [29, 27, 32],
          paper: lightFace ? [255, 255, 255] : [43, 41, 48],
        },
      }),
    ])
  expect(field(true, false)).toEqual([])
  expect(field(false, true)).toEqual([])
  for (const light of [true, false]) {
    const [issue] = field(light, light)
    expect(issue.kind).toBe('field-contrast')
    expect(describeAudit(issue)).toContain('4.5:1')
  }
})

test('a touch field has room to tap and read without zooming', () => {
  const field = (width: number, height: number, font: number) =>
    auditIssues([
      node({
        field: { ink: [0, 0, 0], paper: [255, 255, 255], touch: { width, height, font } },
      }),
    ])
  expect(field(44, 44, 16)).toEqual([])
  for (const issues of [field(43, 44, 16), field(44, 43, 16), field(44, 44, 15)])
    expect(issues.map(i => i.kind)).toEqual(['field-touch'])
})

test('a readable select face does not hide a white-on-white option or placeholder', () => {
  const issues = auditIssues([
    node({
      label: 'field',
      field: {
        ink: [240, 240, 240],
        paper: [24, 24, 24],
        placeholder: [65, 65, 65],
        option: { ink: [250, 250, 250], paper: [255, 255, 255] },
      },
    }),
  ])
  expect(issues.map(issue => issue.label)).toEqual(['field placeholder', 'field option'])
  expect(issues.every(issue => issue.kind === 'field-contrast')).toBe(true)
})

test('a control needs a full hit box in both dimensions even when text zoom is low', () => {
  const target = (width: number, height: number) =>
    auditIssues([node({ target: { width, height } })])
  expect(target(44, 44)).toEqual([])
  expect(target(220, 43).map(issue => issue.kind)).toEqual(['control-touch'])
  expect(target(39, 52).map(describeAudit)[0]).toContain('44px each way')
})
