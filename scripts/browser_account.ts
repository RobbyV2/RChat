import type { Page } from 'playwright-core'

// On phones, open the navigation drawer before using the rail.
export const accountTile = (page: Page) => page.locator('[data-switcher-tile]:visible')

export async function openAccountMenu(page: Page) {
  await accountTile(page).click()
  const menu = page.getByRole('dialog', { name: 'Switch account', exact: true })
  await menu.waitFor()
  return menu
}

export async function openAccountSettings(page: Page) {
  const menu = await openAccountMenu(page)
  await menu.getByRole('button', { name: 'Settings', exact: true }).click()
}
