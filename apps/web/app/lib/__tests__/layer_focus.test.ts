import { expect, test } from 'bun:test'
import {
  anyLayerOpen,
  keepTabInside,
  layerAbove,
  markLayer,
  markTopDialog,
  tabWrap,
  topDialogOpen,
  watchLayers,
} from '../layer_focus'

test('the last native modal stays above portals that mount later', () => {
  const first = { contains: (node: Element) => node === first } as HTMLDialogElement
  const prompt = { contains: (node: Element) => node === prompt } as HTMLDialogElement
  const background = { contains: (node: Element) => node === background } as Element
  const leaveFirst = markTopDialog(first)
  const leavePrompt = markTopDialog(prompt)
  const leaveBackground = markLayer(background)
  try {
    expect(topDialogOpen()).toBe(true)
    expect(layerAbove(prompt)).toBe(false)
    expect(layerAbove(first)).toBe(true)
    expect(layerAbove(background)).toBe(true)
    leavePrompt()
    expect(layerAbove(first)).toBe(false)
    expect(layerAbove(background)).toBe(true)
    leaveFirst()
    expect(layerAbove(background)).toBe(false)
    expect(topDialogOpen()).toBe(false)
  } finally {
    leaveBackground()
    leavePrompt()
    leaveFirst()
  }
})

test('Tab wraps at the ends of the page and brings focus in from outside it', () => {
  expect(tabWrap(-1, 4, false)).toBe(0)
  expect(tabWrap(-1, 4, true)).toBe(3)
  expect(tabWrap(3, 4, false)).toBe(0)
  expect(tabWrap(0, 4, true)).toBe(3)
  expect(tabWrap(1, 4, false)).toBeNull()
  expect(tabWrap(2, 4, true)).toBeNull()
  expect(tabWrap(-1, 0, false)).toBeNull()
})

test('a profile sheet leaves Tab and Shift+Tab to its child dialog', () => {
  const sheet = { contains: () => true } as unknown as HTMLElement
  const dialog = { contains: (el: Element) => el === dialog } as Element
  const leaveSheet = markLayer(sheet)
  const leaveDialog = markLayer(dialog)
  try {
    let used = false
    for (const shiftKey of [false, true])
      keepTabInside(sheet, {
        key: 'Tab',
        shiftKey,
        defaultPrevented: false,
        preventDefault: () => {
          used = true
        },
      })
    expect(used).toBe(false)
  } finally {
    leaveDialog()
    leaveSheet()
  }
})

test('a nested panel owns its keys until it leaves, including when the outer panel unmounts first', () => {
  const inner = { contains: (node: Element) => node === inner } as Element
  const outer = { contains: (node: Element) => node === outer || node === inner } as Element
  const leaveOuter = markLayer(outer)
  const leaveInner = markLayer(inner)
  try {
    expect(layerAbove(outer)).toBe(true)
    expect(layerAbove(inner)).toBe(false)
    leaveOuter()
    expect(layerAbove(inner)).toBe(false)
  } finally {
    leaveInner()
    leaveOuter()
  }
  expect(layerAbove(outer)).toBe(false)
})

test('layer visibility follows the whole window until its last panel closes', () => {
  const seen: boolean[] = []
  const stop = watchLayers(() => seen.push(anyLayerOpen()))
  const panel = {} as Element
  const native = {} as HTMLDialogElement
  const leavePanel = markLayer(panel)
  const leaveNative = markTopDialog(native)
  try {
    leavePanel()
    leavePanel()
    expect(seen).toEqual([true])
    expect(anyLayerOpen()).toBe(true)
    leaveNative()
    leaveNative()
    expect(seen).toEqual([true, false])
    expect(anyLayerOpen()).toBe(false)
    stop()
    markTopDialog(native)()
    expect(seen).toEqual([true, false])
  } finally {
    stop()
    leaveNative()
    leavePanel()
  }
})
