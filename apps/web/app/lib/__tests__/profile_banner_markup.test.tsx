import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ProfileBanner } from '../../components/profile_banner'

test('the banner strip takes its color and one of the named heights', () => {
  const html = renderToStaticMarkup(<ProfileBanner background="#336699" size="xs" rounded />)
  expect(html).toContain('aria-hidden="true"')
  expect(html).toContain('background:#336699')
  expect(html).toContain('h-8')
  expect(html).toContain('rounded-lg')
  expect(renderToStaticMarkup(<ProfileBanner background={null} size="xl" />)).toContain('h-24')
})
