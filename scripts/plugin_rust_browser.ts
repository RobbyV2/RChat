import { chromium, firefox, webkit } from 'playwright-core'
import { GET } from '../apps/web/app/plugin-builder/route'
import assert from 'node:assert/strict'

const [pin, ...files] = process.argv.slice(2)
if (!/^[0-9a-f]{64}$/.test(pin) || files.length < 3)
  throw new Error('Pass the manifest SHA-256, manifest.json, rustc.wasm.gz and sysroot.tar.gz.')
const bundle = await Bun.build({
  entrypoints: ['apps/web/app/lib/__tests__/browser/plugin_rust.ts'],
  target: 'browser',
  define: {
    'process.env.NODE_ENV': '"production"',
    'process.env': '{}',
    __PLUGIN_SDK_SOURCE__: JSON.stringify(await Bun.file('crates/plugin-sdk/src/lib.rs').text()),
  },
})
if (!bundle.success) throw new AggregateError(bundle.logs)
const js = await bundle.outputs[0].text()
const engine = process.env.PLUGIN_BROWSER || 'chromium'
const settings = {
  firefox: { browser: firefox, executablePath: process.env.FIREFOX_PATH },
  chromium: { browser: chromium, executablePath: process.env.CHROMIUM_PATH },
  webkit: { browser: webkit, executablePath: process.env.WEBKIT_PATH },
}
if (engine !== 'firefox' && engine !== 'chromium' && engine !== 'webkit')
  throw new Error('Invalid browser')
const { browser, executablePath } = settings[engine]
const context = await browser.launchPersistentContext('', {
  headless: true,
  executablePath,
  serviceWorkers: 'block',
  ...(engine === 'chromium' && { chromiumSandbox: true }),
})
console.log(engine, context.browser()?.version())
try {
  context.on('page', page => {
    page.on('pageerror', error => console.error(error))
    page.on('console', msg => console.log(msg.text()))
  })
  const unexpected: string[] = []
  await context.route('**/*', async route => {
    const { origin, pathname } = new URL(route.request().url())
    if (origin === 'https://rchat.test') {
      if (pathname === '/')
        return route.fulfill({
          contentType: 'text/html',
          body: '<!doctype html><meta charset=utf-8><input type=file multiple><button disabled>Build</button><pre></pre><script type="module" src="/test.js"></script>',
        })
      if (pathname === '/test.js')
        return route.fulfill({ contentType: 'text/javascript', body: js })
      if (pathname === '/plugin-builder/') {
        const response = GET()
        return route.fulfill({
          headers: Object.fromEntries(response.headers),
          body: await response.text(),
        })
      }
      if (/^\/plugin-rust\/(bridge|compiler|wasi|thread|sysroot)\.js$/.test(pathname))
        return route.fulfill({
          contentType: 'text/javascript',
          body: await Bun.file('apps/web/public' + pathname).text(),
        })
    }
    unexpected.push(route.request().url())
    return route.abort()
  })
  const page = await context.newPage()
  await page.goto('https://rchat.test/#' + pin)
  assert.equal(await page.evaluate(() => crossOriginIsolated), false)
  await page.locator('button').click()
  await page.waitForFunction(() =>
    /Builder available|Failed/.test(document.querySelector('pre')!.textContent!)
  )
  const capability = await page.locator('pre').innerText()
  if (process.env.PLUGIN_EXPECT_UNAVAILABLE === '1') {
    assert.match(capability, /need an isolated builder tab with shared WebAssembly memory/)
    assert.deepEqual(unexpected, [])
  } else {
    assert.match(capability, /Builder available/)
    await page.locator('input').setInputFiles(files)
    for (let i = 0; i < files.length + 5; i++) {
      await page.waitForFunction(
        () =>
          !document.querySelector('button')!.disabled ||
          /Passed|Failed/.test(document.querySelector('pre')!.textContent!),
        undefined,
        { timeout: 90000 }
      )
      if (!(await page.locator('button').isEnabled())) break
      await page.locator('button').click()
    }
    await page.waitForFunction(
      () => /Passed|Failed/.test(document.querySelector('pre')!.textContent!),
      undefined,
      { timeout: 90000 }
    )
    const log = await page.locator('pre').innerText()

    assert.match(log, /Passed/)
    assert.match(log, /Cancelled build/)
    assert.equal(log.match(/Reusing letters/g)?.length, 1)
    assert.deepEqual(unexpected, [])
  }
} finally {
  await context.close()
}
