import { fileURLToPath } from 'node:url'
import type { Page } from 'playwright-core'

// Serve the same crypto builds that the app loads when a peer identity starts.
export function serveBrowserCrypto(page: Page) {
  return page.route(
    /^https:\/\/shown\.test\/wasm\/rchat_crypto_wasm(?:_bg\.wasm|(?:_js)?\.js)$/,
    route => {
      const { pathname } = new URL(route.request().url())
      return route.fulfill({
        path: fileURLToPath(new URL('../apps/web/public' + pathname, import.meta.url)),
        contentType: pathname.endsWith('.wasm') ? 'application/wasm' : 'application/javascript',
      })
    }
  )
}
