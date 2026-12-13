import { describe, expect, test } from 'bun:test'
import { fieldClassOf } from '../controls'

const words = (shape: Parameters<typeof fieldClassOf>[0], fill = false) =>
  fieldClassOf(shape, fill).split(' ')

describe('fieldClassOf', () => {
  test('fills its place only where asked or by default', () => {
    expect(words({}, true)).toContain('w-full')
    expect(words({}, false)).not.toContain('w-full')
    expect(words({ fill: false }, true)).not.toContain('w-full')
  })

  test('a field that does not grow keeps its own width', () => {
    expect(words({})).toContain('flex-1')
    const fixed = words({ grow: false, width: 24 })
    expect(fixed).not.toContain('flex-1')
    expect(fixed).toContain('flex-none')
    expect(fixed).toContain('w-24')
  })

  test('a small field grows only when asked', () => {
    expect(words({ size: 'sm' })).not.toContain('flex-1')
    const smallGrow = words({ size: 'sm', grow: true })
    expect(smallGrow).toContain('min-w-0')
    expect(smallGrow).toContain('flex-1')
  })

  test('widths come from the scale', () => {
    const scaled = words({ maxWidth: 40, minWidth: 36, basis: 48 })
    expect(scaled).toContain('max-w-40')
    expect(scaled).toContain('min-w-36')
    expect(scaled).toContain('basis-48')
  })

  test('a fitted select is never narrower than its choice', () => {
    const fitted = words({ fit: true })
    expect(fitted).toContain('w-auto')
    expect(fitted).toContain('min-w-fit')
    expect(fitted).not.toContain('min-w-0')
  })

  test('the edge, the surface and the text follow their variants', () => {
    expect(words({ wrong: true })).toContain('edge-error')
    expect(words({})).toContain('edge-outline')
    expect(words({ surface: 'high' })).toContain('bg-surface-container-high')
    const monoXs = words({ mono: true, textSize: 'xs' })
    expect(monoXs).toContain('font-mono')
    expect(monoXs).toContain('text-xs')
    expect(words({ muted: true })).toContain('text-on-surface-variant')
    expect(words({ muted: true })).not.toContain('text-on-surface')
  })
})
