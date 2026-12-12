import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Credits } from '../../components/fx/credits'

test('credits name the bundled fonts and their licenses and have no network assets', () => {
  const html = renderToStaticMarkup(
    <Credits projects={[{ name: 'react', license: 'MIT' }]} close={() => {}} />
  )
  expect(html).toContain('Thanks to everyone who runs an instance.')
  expect(html).toContain('Silkscreen')
  expect(html).toContain('Pixelify Sans')
  expect(html).toContain('SIL Open Font License 1.1')
  expect(html).toContain('react')
  expect(html).toContain('MIT')
  const content = html.replaceAll('xmlns="http://www.w3.org/2000/svg"', '')
  expect(content).not.toMatch(/rchat|https?:|<(?:img|a)\b/i)
})
