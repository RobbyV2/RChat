import { expect, test } from 'bun:test'
import { profileBannerSvg } from '../profile_banner'

test('a user keeps the same contour drawing across views and color changes', () => {
  const banner = profileBannerSvg('river', '#FEfeFe')
  expect(banner).toBe(profileBannerSvg('river', '#fefefe'))
  const geometry = (svg: string) => svg.slice(svg.indexOf('<path'))
  expect(geometry(banner)).toBe(geometry(profileBannerSvg('river', '#000000')))
  const different = new Set(
    Array.from({ length: 500 }, (_, i) => geometry(profileBannerSvg('river' + i, '#fe80a0')))
  )
  expect(different.size).toBe(500)
  expect(banner).toContain('width="1600" height="384"')
  expect(banner).toContain('viewBox="0 0 400 96"')
})

test('the downloadable image contains only validated color and generated geometry', () => {
  const banner = profileBannerSvg('someone<Title/>', '#fff"/><image href="local"/>')
  expect(banner).not.toMatch(/someone|<Title|href|<image|NaN|Infinity/)
  expect(banner).toContain('fill="#6750a4"')
  expect(banner).toContain('<circle')
  expect(banner.match(/<path/g)?.length).toBeGreaterThanOrEqual(3)
})
