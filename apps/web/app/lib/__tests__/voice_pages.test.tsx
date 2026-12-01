import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { VoicePages } from '../../components/voice_pages'
import { gridPages } from '../voice_layout'

function stage(width: number, height: number, first: number, seats: number) {
  const box = { width, height }
  const tiles = Array.from({ length: seats }, (_, i) => i + 1)
  return renderToStaticMarkup(
    <VoicePages
      tiles={tiles}
      pages={gridPages(seats, box)}
      firstTile={{ current: first }}
      stageBox={box}
      renderTile={seat => <span key={seat}>Seat {seat}</span>}
    />
  )
}

test('a landscape call labels both page choices and puts space between the tiles and controls', () => {
  const html = stage(524, 220, 6, 9)
  const choices = html.slice(html.indexOf('aria-label="Participant pages"'))
  expect(html.substring(0, html.indexOf('>'))).toContain('gap-(--space-md)')
  expect(choices).toContain('>Pages</span>')
  const buttons = [...choices.matchAll(/<button\b([^>]*)>([\s\S]*?)<\/button>/g)]
  expect(buttons).toHaveLength(2)
  for (const [i, button] of buttons.entries()) {
    expect(button[1]).toContain(`aria-label="Page ${i + 1} of 2"`)
    expect(button[1].includes('aria-current="page"')).toBe(i === 1)
    expect(button[2]).toContain(`>${i + 1}</span>`)
  }
})

test('a narrow call with many pages uses two navigation buttons and a visible page count', () => {
  const html = stage(320, 660, 0, 25)
  const choices = html.slice(html.indexOf('aria-label="Participant pages"'))
  expect(choices.match(/<button\b/g)).toHaveLength(2)
  expect(choices).toContain('aria-label="Previous page"')
  expect(choices).toContain('aria-label="Next page"')
  const count = choices.match(/<span role="status" class="([^"]*)">Page 1 of 7<\/span>/)
  expect(count).not.toBeNull()
  expect(count?.[1]).not.toContain('sr-only')
})
