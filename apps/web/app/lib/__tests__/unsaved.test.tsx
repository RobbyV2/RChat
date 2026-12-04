import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { UnsavedBar, unsavedEdits } from '../../components/unsaved'
import { pendingOf, resetAll, saveAll, type PendingEdit } from '../unsaved'

const form = (over: Partial<PendingEdit> = {}, calls: string[] = [], name = 'form') => ({
  dirty: true,
  valid: true,
  saving: false,
  save: () => void calls.push(`save ${name}`),
  reset: () => void calls.push(`reset ${name}`),
  ...over,
})

describe('the edits a settings page holds', () => {
  test('wait while any form holds edits, and save only when every one of them can', () => {
    expect(pendingOf([])).toEqual({ dirty: false, saving: false, canSave: false })
    expect(pendingOf([form({ dirty: false }), form()])).toEqual({
      dirty: true,
      saving: false,
      canSave: true,
    })
    expect(pendingOf([form(), form({ valid: false })]).canSave).toBe(false)
    expect(pendingOf([form(), form({ saving: true })])).toEqual({
      dirty: true,
      saving: true,
      canSave: false,
    })
    // A form without edits that could not be saved holds nothing back.
    expect(pendingOf([form(), form({ dirty: false, valid: false })]).canSave).toBe(true)
  })

  test('Save changes and Reset reach only the forms that hold edits', () => {
    const calls: string[] = []
    const forms = [
      form({}, calls, 'about'),
      form({ dirty: false }, calls, 'colors'),
      form({ valid: false }, calls, 'join'),
      form({ saving: true }, calls, 'busy'),
    ]
    saveAll(forms)
    resetAll(forms)
    expect(calls).toEqual(['save about', 'reset about', 'reset join'])
  })

  test('every way out waits while edits are held, and the bar stands out each time', () => {
    const page = unsavedEdits()
    let left = 0
    const leave = () => void (left += 1)
    page.guard(leave)
    expect([left, page.flashed()]).toEqual([1, 0])
    page.report('about', form())
    page.guard(leave)
    page.guard(leave)
    expect([left, page.flashed()]).toEqual([1, 2])
    page.report('about', form({ dirty: false }))
    page.guard(leave)
    expect(left).toBe(2)
    page.report('about', null)
    expect(page.forms()).toEqual([])
  })

  test('the bar shows only while edits are held, with Reset and Save changes', () => {
    const page = unsavedEdits()
    expect(renderToStaticMarkup(<UnsavedBar page={page} />)).toBe('')
    page.report('about', form())
    const html = renderToStaticMarkup(<UnsavedBar page={page} />)
    expect(html).toContain('data-unsaved-bar=""')
    expect(html).toContain('aria-label="Unsaved changes"')
    expect(html).toContain('You have unsaved changes.')
    expect(html).toContain('>Reset</button>')
    expect(html).toContain('>Save changes</button>')
    page.report('about', form({ valid: false }))
    const held = renderToStaticMarkup(<UnsavedBar page={page} />)
    expect(/<button[^>]*disabled=""[^>]*>Save changes<\/button>/.test(held)).toBe(true)
  })
})
