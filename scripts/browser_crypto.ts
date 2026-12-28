import { fileURLToPath } from 'node:url'
import type { Page } from 'playwright-core'

// Peer identities need the app's permissions, crypto and P2P modules.
export function serveBrowserCrypto(page: Page) {
  return page.route(
    /^https:\/\/shown\.test\/wasm\/rchat_(?:(?:crypto|p2p)_)?wasm(?:_bg\.wasm|(?:_js)?\.js)$/,
    route => {
      const { pathname } = new URL(route.request().url())
      return route.fulfill({
        path: fileURLToPath(new URL('../apps/web/public' + pathname, import.meta.url)),
        contentType: pathname.endsWith('.wasm') ? 'application/wasm' : 'application/javascript',
      })
    }
  )
}
