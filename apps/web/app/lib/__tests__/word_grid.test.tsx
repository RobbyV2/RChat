import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PassSwitch, WordGrid } from '../../components/word_grid'
import { gridLook } from '../layout'

test('word choices fit the panel and retain long labels and selection order', () => {
  const words = ['electrocardiogram', 'sky', 'counterclockwise']
  const html = renderToStaticMarkup(
    <WordGrid words={words} selected={[words[2], words[0]]} onChange={() => {}} />
  )
  expect(html).toContain(gridLook('words', 'sm'))
  expect(html).toMatch(/wrap-anywhere">electrocardiogram<\/span>/)
  expect(html.match(/aria-pressed="\w+"/g)).toEqual([
    'aria-pressed="true"',
    'aria-pressed="false"',
    'aria-pressed="true"',
  ])
  expect(html.match(/aria-label="Remove [^"]+"/g)).toEqual([
    'aria-label="Remove 1. counterclockwise"',
    'aria-label="Remove 2. electrocardiogram"',
  ])
  expect(html).toContain('2/7 words in order')
  expect(html).not.toContain('truncate')
})

test('password choices use the available panel width with full labels', () => {
  const html = renderToStaticMarkup(
    <PassSwitch value="words" label="Current password type" onChange={() => {}} />
  )
  expect(html).toContain('class="action-grid" role="group" aria-label="Current password type"')
  expect(html).toContain('>Password<')
  expect(html).toContain('>Word grid<')
  expect(html).not.toContain('truncate')
})
