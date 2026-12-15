// Smoke test for a desktop build made with `--features smoke`; scripts/smoke.sh prepends
// SMOKE_INSTANCE and SMOKE_HOLD and starts the app with an `rchat://` link to the instance.
// Checks that the link waits for a click before switching instance, enters as a guest, saves
// files through the shell, checks the app's own server when SMOKE_SERVER names its port, opens
// Settings and checks the desktop parts, then reports through a smoke:// navigation the shell
// turns into the exit code.
;(() => {
  if (window.top !== window) return
  const done = (ok, why = '') => {
    location.href = ok ? 'smoke://pass/' : `smoke://fail/${encodeURIComponent(why)}`
  }
  const sleep = ms => new Promise(r => setTimeout(r, ms))
  const wait = async (what, test, ms = 20000) => {
    for (const end = Date.now() + ms; Date.now() < end; await sleep(200)) {
      const got = test()
      if (got) return got
    }
    throw new Error(`timed out waiting for ${what}`)
  }
  const find = (sel, text) =>
    [...document.querySelectorAll(sel)].find(e => e.textContent.includes(text))
  const exact = (sel, text) =>
    [...document.querySelectorAll(sel)].find(e => e.textContent.trim() === text)
  const settingsButton = () => document.querySelector('button[aria-label="Settings"]')
  const invoke = (cmd, args, options) => window.__TAURI_INTERNALS__.invoke(cmd, args, options)
  const bytes = text => new TextEncoder().encode(text)
  const chunk = (id, text) => invoke('save_chunk', bytes(text), { headers: { 'x-save': `${id}` } })
  const PHASE = 'rchat_smoke_phase'

  // First page: the link from the command line asks before it changes the instance. A save left
  // open here must be dropped when the page goes away.
  const confirmLink = async () => {
    const host = SMOKE_INSTANCE.replace(/^https?:\/\//, '').replace(/\/$/, '')
    const dialog = await wait('switch dialog', () =>
      [...document.querySelectorAll('[role="dialog"]')].find(d =>
        d.textContent.includes('Open instance link?')
      )
    )
    const shown = [...dialog.querySelectorAll('*')].find(e => e.textContent === host)
    if (!shown) throw new Error(`dialog shows ${dialog.querySelector('p')?.textContent}`)
    await sleep(1500)
    if (!dialog.isConnected) throw new Error('dialog closed without a click')
    if (!find('button', 'Connect')) throw new Error('instance changed without a click')
    const leaked = await invoke('save_begin', { name: 'leaked.txt' })
    await chunk(leaked, 'never finished')
    exact('button', 'Open').click()
  }

  const saves = async () => {
    const id = await invoke('save_begin', { name: '../smoke.txt' })
    await chunk(id, 'hello ')
    await chunk(id, 'world')
    await invoke('save_end', { id, ok: true })
    const dropped = await invoke('save_begin', { name: 'aborted.txt' })
    await chunk(dropped, 'half')
    await invoke('save_end', { id: dropped, ok: false })
    const stale = await chunk(dropped, 'more').then(
      () => false,
      () => true
    )
    if (!stale) throw new Error('an aborted save took more data')
  }

  // The app's own server, set up by the shell for this run: its API answers, it serves the
  // bundled web app, and the shell reports it as running.
  const ownServer = async () => {
    if (!SMOKE_SERVER) return
    const origin = `http://127.0.0.1:${SMOKE_SERVER}`
    const health = await fetch(`${origin}/api/health`).then(r => r.json())
    if (health.ok !== true) throw new Error('own server: no health answer')
    const page = await fetch(`${origin}/`)
    const html = await page.text()
    if (!page.ok || !/<html/i.test(html) || !html.includes('/_next/static/'))
      throw new Error(`own server: no web app at / (${page.status})`)
    const missing = await fetch(`${origin}/_next/static/none.js`)
    if (missing.status !== 404) throw new Error(`own server: a missing file gave ${missing.status}`)
    const status = await invoke('server_status')
    if (status.state !== 'running' || status.url !== origin)
      throw new Error(`own server: status ${status.state} ${status.url} ${status.error}`)
    const logs = await invoke('server_logs', { after: 0 })
    if (!logs.lines.some(l => l.text.endsWith(`Listening on ${origin}`)))
      throw new Error('own server: no start-up line in the log')
    const prefs = await invoke('desktop_settings')
    if (prefs.server.database_url !== '' || prefs.server.database_url_set !== false)
      throw new Error('own server: settings without the secret flags')
  }

  // Two peers in the page open a data channel over host candidates and exchange a message.
  // WebKitGTK has no WebRTC of its own; on Linux the shell's plugin provides it.
  const webRtc = async () => {
    if (typeof window.RTCPeerConnection !== 'function') throw new Error('WebRTC is unavailable')
    if (!window.navigator.mediaDevices?.getUserMedia)
      throw new Error('Media capture is unavailable')
    const within = (what, promise) =>
      Promise.race([promise, sleep(20000).then(() => Promise.reject(new Error(what)))])
    const a = new window.RTCPeerConnection({ iceServers: [] })
    const b = new window.RTCPeerConnection({ iceServers: [] })
    try {
      // Candidates wait until the other side has the description they belong to.
      const relay = (from, to) => {
        const held = []
        from.onicecandidate = e => {
          if (!e.candidate) return
          if (to.remoteDescription) to.addIceCandidate(e.candidate)
          else held.push(e.candidate)
        }
        return () => held.splice(0).forEach(c => to.addIceCandidate(c))
      }
      const toB = relay(a, b)
      const toA = relay(b, a)
      const sent = a.createDataChannel('smoke')
      const opened = new Promise(resolve => (sent.onopen = resolve))
      const heard = new Promise(resolve => {
        b.ondatachannel = e => (e.channel.onmessage = m => resolve(m.data))
      })
      await a.setLocalDescription(await a.createOffer())
      await b.setRemoteDescription(a.localDescription)
      toB()
      await b.setLocalDescription(await b.createAnswer())
      await a.setRemoteDescription(b.localDescription)
      toA()
      await within('the data channel did not open', opened)
      sent.send('ping')
      if ((await within('no message arrived', heard)) !== 'ping')
        throw new Error('the data channel changed the message')
    } finally {
      a.close()
      b.close()
    }
  }

  const run = async () => {
    await webRtc()
    if (!sessionStorage.getItem(PHASE)) {
      await confirmLink()
      const dialog = await wait('instance link preview', () =>
        [...document.querySelectorAll('[role="dialog"]')].find(
          d => d.querySelector('h2')?.textContent === 'Open instance link'
        )
      )
      const button = label =>
        [...dialog.querySelectorAll('button')].find(b => b.textContent.trim() === label)
      const trust = await wait('instance trust notice', () => button('I trust this app'))
      if (
        trust.closest('section')?.querySelector('p strong')?.textContent !==
        new window.URL(SMOKE_INSTANCE).host
      )
        throw new Error('unexpected host in trust notice')
      if (!dialog.textContent.includes('Guests allowed'))
        throw new Error('guest access missing from instance preview')
      trust.click()
      const guest = await wait('guest sign-in', () => button('Browse as a guest'))
      // A full navigation starts the next smoke phase in the new document.
      sessionStorage.setItem(PHASE, 'guest')
      guest.click()
      await wait('guest chat', () => !dialog.isConnected && settingsButton())
      // In-page navigation also needs to exercise disposal of the unfinished save.
      location.reload()
      return
    }
    const info = window.__RCHAT_DESKTOP__
    if (!info) throw new Error('no desktop info')
    const titleBar = await wait('visible desktop title bar', () => {
      const bar = document.querySelector('[data-tauri-drag-region]')
      return (
        document.documentElement.dataset.chrome === info.os &&
        bar?.getBoundingClientRect().height > 0 &&
        bar
      )
    })
    if (info.os !== 'macos') {
      await wait('window buttons', () => titleBar.querySelector('button[aria-label="Close"]'))
      await wait('application menu', () => titleBar.querySelector('button[aria-label="App menu"]'))
    }

    const settings = await wait('chat settings button', settingsButton)

    const prefs = await invoke('desktop_settings')
    if (typeof prefs.minimize_to_tray !== 'boolean' || typeof prefs.server?.port !== 'number')
      throw new Error('settings command failed')
    if ('capture_programs' in prefs) throw new Error('program names in ordinary settings')
    await invoke('set_desktop_settings', {
      settings: {
        ...prefs,
        capture_programs: ['../invalid'],
        auto_update: !prefs.auto_update,
        resume_server: !prefs.resume_server,
        boot: { ...prefs.boot, client: !prefs.boot.client, server: !prefs.boot.server },
        server: { ...prefs.server, set_up: !prefs.server.set_up },
      },
    })
    const kept = await invoke('desktop_settings')
    if (kept.auto_update === prefs.auto_update) throw new Error('settings were not saved')
    if (kept.boot.client !== prefs.boot.client || kept.boot.server !== prefs.boot.server)
      throw new Error('a generic settings save changed startup')
    if (kept.resume_server !== prefs.resume_server || kept.server.set_up !== prefs.server.set_up)
      throw new Error('the page changed settings that belong to the shell')
    await invoke('set_desktop_settings', { settings: prefs })
    await invoke('set_badge', { count: 3 })
    const denied = await invoke('plugin:opener|open_url', { url: 'https://example.com' }).then(
      () => false,
      () => true
    )
    if (!denied) throw new Error('a plugin command outside the capability was allowed')
    if ((await invoke('notify_permission')) !== 'granted') throw new Error('no notifications')
    await saves()
    await ownServer()

    settings.click()
    await wait('desktop settings', () => {
      document.querySelector('[data-settings-section="desktop"]')?.click()
      return find('p', 'Window and notifications')
    })
    const update = await invoke('update_status')
    if (update.phase === 'unavailable') {
      await wait('update explanation', () => find('p', update.reason))
    } else {
      await wait('update button', () => exact('button', 'Check for updates'))
    }
    const installed = await invoke('update_action', {
      action: 'install',
      token: update.token,
    }).then(
      () => true,
      () => false
    )
    if (installed) throw new Error('unverified update accepted')
    await sleep(SMOKE_HOLD * 1000)
    done(true)
  }

  addEventListener('DOMContentLoaded', () =>
    setTimeout(() => run().catch(e => done(false, String(e?.message ?? e))), 1000)
  )
})()
