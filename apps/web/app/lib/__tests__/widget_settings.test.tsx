import { expect, test } from 'bun:test'
import { useState } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { useWidgetSelection } from '../../components/widget_settings'

function selectionAfter(start: string, result: string, ...later: string[]) {
  let finish: (key: string) => void
  let selected = ''
  function Picker() {
    const [step, advance] = useState(0)
    const picker = useWidgetSelection()
    if (step === 0) picker.select(start)
    if (step === 1) finish = picker.finish
    if (step > 0 && step <= later.length) picker.select(later[step - 1])
    if (step === later.length + 1) finish(result)
    if (step <= later.length + 1) advance(step + 1)
    selected = picker.selected
    return null
  }
  renderToStaticMarkup(<Picker />)
  return selected
}

test('saving or removing a widget keeps a newer selection', () => {
  expect(selectionAfter('a', 'a', 'b')).toBe('b')
  expect(selectionAfter('a', '', 'b')).toBe('b')
  expect(selectionAfter('', 'created', 'b', '')).toBe('')
})

test('creating and removing a widget update the selection when the user stays', () => {
  expect(selectionAfter('', 'created')).toBe('created')
  expect(selectionAfter('a', '')).toBe('')
})
