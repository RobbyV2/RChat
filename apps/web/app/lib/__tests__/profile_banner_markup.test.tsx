import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ProfileBanner } from '../../components/profile_banner'
import { SheetGrip } from '../../components/ui'
import { profileBannerSvg } from '../profile_banner'

test('the banner strip takes its color and one of the named heights', () => {
  const html = renderToStaticMarkup(<ProfileBanner background="#336699" size="xs" rounded />)
  expect(html).toContain('aria-hidden="true"')
  expect(html).toContain('background:#336699')
  expect(html).toContain('h-8')
  expect(html).toContain('rounded-lg')
  expect(html).not.toContain('<button')
  expect(renderToStaticMarkup(<ProfileBanner background={null} size="xl" />)).toContain('h-24')
})

test('the profile strip shows the same artwork as the full banner, and its grip stays separate', () => {
  const html = renderToStaticMarkup(
    <ProfileBanner profile="mira" background="#315a70" size="lg">
      <SheetGrip overBanner />
    </ProfileBanner>
  )
  expect(html).toContain(encodeURIComponent(profileBannerSvg('mira', '#315a70')))
  expect(html).toContain('aria-haspopup="dialog"')
  expect(html).toContain('aria-label="View profile banner"')
  expect(html).toContain('data-sheet-grip')
  expect(html.indexOf('</button>')).toBeLessThan(html.indexOf('data-sheet-grip'))
})
