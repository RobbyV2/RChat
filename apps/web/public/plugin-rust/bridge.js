/* global BroadcastChannel, URL, Blob, Worker */
// COOP severs the opener relationship. Use a fresh same-origin channel for one
// job only. Never use a URL, module name or script supplied by a job.
const page = globalThis
const status = page.document.getElementById('status')
const cancel = page.document.getElementById('cancel')
const token = page.location.hash.slice(1)
const valid = /^[a-f0-9]{32}$/.test(token) && page === page.top
page.history.replaceState(null, '', page.location.pathname)

if (!valid || !page.BroadcastChannel) {
  status.textContent = 'Start a Rust build from Plugins in RChat.'
  cancel.hidden = true
} else {
  const channel = new BroadcastChannel('rchat-rust-' + token)
  let worker
  let finished = false
  let timer
  let release
  const deadline = page.setTimeout(
    () => fail('The Rust build exceeded 20 minutes.'),
    20 * 60 * 1000
  )
  const finish = result => {
    if (finished) return
    finished = true
    page.clearTimeout(timer)
    page.clearTimeout(deadline)
    worker?.terminate()
    release?.()
    channel.postMessage(result)
    channel.close()
    status.textContent = result.message || 'Build complete. Return to RChat to export your package.'
    cancel.hidden = true
    page.close()
  }
  const fail = message => finish({ type: 'error', message })
  const timeout = ms => {
    page.clearTimeout(timer)
    timer = page.setTimeout(() => fail('Rust build timed out.'), ms)
  }
  const stop = () => fail('Rust build cancelled.')
  cancel.onclick = stop
  page.addEventListener('pagehide', stop, { once: true })
  // If the opener was closed or cancelled before this tab could subscribe,
  // release the lock promptly without ever loading a compiler.
  timeout(15000)
  channel.onmessage = ({ data }) => {
    if (data.type === 'cancel') return stop()
    if (data.type !== 'compile' || worker || finished) return
    try {
      timeout(60000)
      const script = new URL('./compiler.js', import.meta.url)
      const url = URL.createObjectURL(
        new Blob(['import ' + JSON.stringify(script.href)], { type: 'text/javascript' })
      )
      try {
        worker = new Worker(url, { type: 'module' })
      } finally {
        URL.revokeObjectURL(url)
      }
      worker.onerror = e => fail(e.message || 'The Rust compiler worker failed.')
      worker.onmessageerror = () => fail('The Rust compiler worker could not reply.')
      worker.onmessage = ({ data: result }) => {
        if (result.type === 'progress') {
          timeout(10 * 60 * 1000)
          status.textContent =
            (result.cached ? 'Reusing ' : 'Compiling ') + data.commands[result.index].crate + '…'
          channel.postMessage(result)
        } else finish(result)
      }
      worker.postMessage(data)
    } catch (error) {
      fail(String(error))
    }
  }
  async function checkSupport() {
    try {
      const memory = new page.WebAssembly.Memory({ initial: 1, maximum: 1, shared: true })
      if (!page.crossOriginIsolated || !(memory.buffer instanceof page.SharedArrayBuffer))
        throw new Error()
    } catch {
      return fail('Rust builds need an isolated builder tab with shared WebAssembly memory.')
    }
    try {
      if (!page.FileSystemFileHandle?.prototype.createWritable) throw new Error()
      await page.navigator.storage.getDirectory()
    } catch {
      return fail(
        'Rust builds need writable browser storage. Check private browsing and site permissions.'
      )
    }
    if (finished) return
    await page.navigator.locks.request('rchat-rust-build', { ifAvailable: true }, lock => {
      if (!lock) return fail('Another Rust build is already running.')
      if (finished) return
      channel.postMessage({ type: 'ready' })
      return new Promise(resolve => {
        release = resolve
      })
    })
  }
  checkSupport().catch(() => fail('The Rust builder could not acquire the device lock.'))
}
