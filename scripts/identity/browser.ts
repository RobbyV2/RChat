import assert from 'node:assert/strict'
import { chromium, type Page } from 'playwright-core'
import { auditIssues, describeAudit } from '../../apps/web/app/lib/layout_audit'
import { layoutIssues, describeIssue } from '../../apps/web/app/lib/layout_check'
import { measure } from '../layout_audit_measure'
import { freePort, withSite, type Site } from './instance'

export const layoutCheck = async (page: Page) => {
  await page.evaluate(async () => {
    await document.fonts.ready
    await Promise.allSettled(
      document
        .getAnimations()
        .filter(a => a.playState === 'running' && a.effect?.getComputedTiming().iterations === 1)
        .map(a => a.finished)
    )
  })
  const { layout, audit, frame } = await measure(page)
  assert.deepEqual(layoutIssues(layout, frame).map(describeIssue), [])
  assert.deepEqual(auditIssues(audit).map(describeAudit), [])
}

type Scenario = (
  site: Site,
  page: Page,
  mobile: boolean,
  anotherPage: () => Promise<Page>
) => Promise<void>

export async function scenarios(
  label: string,
  run: Scenario,
  env?: Record<string, string> | ((port: number) => Record<string, string>)
) {
  const browser = await chromium.launch()
  try {
    for (const mobile of [false, true]) {
      for (const colorScheme of ['dark', 'light'] as const) {
        const viewport = mobile ? { width: 390, height: 844 } : { width: 1280, height: 800 }
        const pages: Page[] = []
        const errors: string[] = []
        const anotherPage = async () => {
          const page = await browser.newPage({
            viewport,
            colorScheme,
            serviceWorkers: 'block',
            isMobile: mobile,
            hasTouch: mobile,
            reducedMotion: 'reduce',
          })
          pages.push(page)
          page.setDefaultTimeout(15_000)
          page.on('pageerror', e => errors.push(e.name))
          await page.addInitScript(theme => localStorage.setItem('rchat_theme', theme), colorScheme)
          return page
        }
        const port = await freePort()
        await withSite(
          async site => {
            try {
              await run(site, await anotherPage(), mobile, anotherPage)
              assert.deepEqual(errors, [])
              console.log(viewport.width, colorScheme, label, 'passed')
            } finally {
              await Promise.all(pages.map(page => page.close()))
            }
          },
          { port, env: typeof env === 'function' ? env(port) : env }
        )
      }
    }
  } finally {
    await browser.close()
  }
}
