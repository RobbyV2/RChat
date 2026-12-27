/* global TextEncoder, TextDecoder, atob, btoa, fetch, XMLHttpRequest, window, navigator, location, document */
// The export's scripts stay inert until the storage adapters are installed,
// including the first paint script that reads a saved theme. A failed load
// must never fall back to a prior occupant's unprotected Web Storage.
const encoder = new TextEncoder()
const decoder = new TextDecoder('utf-8', { fatal: true })
const from64 = text => Uint8Array.from(atob(text), c => c.charCodeAt(0))
const to64 = bytes => {
  let text = ''
  for (let i = 0; i < bytes.length; i += 8192)
    text += String.fromCharCode(...bytes.subarray(i, i + 8192))
  return btoa(text)
}

function storage(values = new Map(), commit = () => {}) {
  function change(edit) {
    const next = new Map(values)
    edit(next)
    commit(next)
    values = next
  }
  return {
    get length() {
      return values.size
    },
    key: i => Array.from(values.keys())[i] ?? null,
    getItem: key => values.get(String(key)) ?? null,
    setItem: (key, value) => change(next => next.set(String(key), String(value))),
    removeItem: key => change(next => next.delete(String(key))),
    clear: () => change(next => next.clear()),
  }
}

async function privateStores() {
  const opts = { mode: 'same-origin', cache: 'no-store', credentials: 'omit', redirect: 'error' }
  const get = async name => {
    const response = await fetch('/.rchat-cli/' + name, opts)
    if (!response.ok) throw new Error('Private storage unavailable')
    return response
  }
  const [crypto, keyResponse, snapshot, tabSnapshot] = await Promise.all([
    import('/wasm/rchat_crypto_wasm_js.js'),
    get('page-key'),
    get('secrets'),
    get('tabs'),
  ])
  const key = new Uint8Array(await keyResponse.arrayBuffer())
  if (key.length !== 32) throw new Error('Missing page key')
  const { aeads, hashes } = JSON.parse(crypto.describe())
  const cipher = aeads.xchacha20poly1305
  const context = store => encoder.encode('rchat-cli-web:' + store + ':v1')
  const seal = (name, values) => {
    const nonce = crypto.randomBytes(24)
    const bytes = encoder.encode(JSON.stringify([...values]))
    const sealed = crypto.aeadSeal(cipher, key, nonce, context(name), bytes)
    bytes.fill(0)
    const record = new Uint8Array(nonce.length + sealed.length)
    record.set(nonce)
    record.set(sealed, nonce.length)
    return record
  }
  const open = (name, text) => {
    if (!text) return new Map()
    const bytes = typeof text === 'string' ? from64(text) : text
    const data = crypto.aeadOpen(
      cipher,
      key,
      bytes.subarray(0, 24),
      context(name),
      bytes.subarray(24)
    )
    try {
      return new Map(JSON.parse(decoder.decode(data)))
    } finally {
      data.fill(0)
    }
  }

  // The account book and credentials never enter browser storage. The app's
  // synchronous settings API only acknowledges a mutation after the CLI has
  // accepted it. A stale tab cannot roll back a newer snapshot.
  const persist = (path, name, response) => {
    let tag = response.headers.get('etag')
    return next => {
      const req = new XMLHttpRequest()
      req.open('PUT', '/.rchat-cli/' + path, false)
      req.setRequestHeader('If-Match', tag)
      req.send(seal(name, next))
      if (req.status !== 204) throw new Error('Reload to refresh the private web profile')
      tag = req.getResponseHeader('etag')
    }
  }
  const local = storage(open('local', await snapshot.text()), persist('secrets', 'local', snapshot))
  const saveTabs = persist('tabs', 'tabs', tabSnapshot)
  let tabs = open('tabs', await tabSnapshot.text())
  let session = storage()
  try {
    const native = window.sessionStorage
    const slot = 'rchat-cli-web-v1'
    let id
    try {
      id = open('session', native.getItem(slot)).get('id')
    } catch {
      native.removeItem(slot)
    }
    // A tab can have a pending login verifier. Only an opaque, authenticated
    // handle goes in sessionStorage. Its contents stay with the CLI.
    id ??= to64(crypto.randomBytes(24))
    session = storage(new Map(tabs.get(id)), next => {
      if (next.size) native.setItem(slot, to64(seal('session', new Map([['id', id]]))))
      else native.removeItem(slot)
      const updated = new Map(tabs)
      if (next.size) updated.set(id, [...next])
      else updated.delete(id)
      saveTabs(updated)
      tabs = updated
    })
  } catch {
    // This browser does not offer tab storage. Keep it in memory.
  }
  // Only bounded JSON records use this database. No account names, search
  // keys or timestamps are needed outside the authenticated envelope.
  let records
  try {
    const db = window.indexedDB
    if (db && keyResponse.headers.get('x-rchat-profile') === 'persistent') {
      const indexKey = crypto.hkdf(hashes.sha256, key, new Uint8Array(), context('index'), 32)
      records = {
        database: () => db.open('rchat-cli-records-v1', 1),
        id: name => to64(crypto.hmac(hashes.sha256, indexKey, encoder.encode(name))),
        seal: (name, rows) => seal('records:' + name, rows),
        open: (name, bytes) => open('records:' + name, bytes),
      }
    }
  } catch {
    // Other profile data remains available without browser databases.
  }
  return { local, session, records }
}

async function start() {
  if (navigator.serviceWorker?.controller) throw new Error('Unexpected service worker')
  const host = location.hostname
  const { local, session, records } =
    host.endsWith('.localhost') || host === '127.0.0.1'
      ? await privateStores()
      : { local: storage(), session: storage() }
  Object.defineProperties(window, {
    localStorage: { value: local },
    sessionStorage: { value: session },
    __RCHAT_CLI_RECORDS__: { value: records },
    // Never open a native database or cache with the authority of a previous
    // occupant. Features without a private backend must report unavailable.
    indexedDB: { value: undefined },
    caches: { value: undefined },
  })

  const deferred = []
  for (const slot of document.querySelectorAll('template[data-rchat-script]')) {
    const node = slot.content.firstElementChild
    const script = document.createElement('script')
    // Dynamically created scripts default to async. Only opt in when the
    // original tag did, and let classic inline scripts run before modules.
    script.async = false
    for (const attr of node.attributes) script.setAttribute(attr.name, attr.value)
    script.textContent = node.textContent
    if (!script.async && (script.type === 'module' || (script.src && script.defer))) {
      deferred.push([slot, script])
    } else if (
      !script.async &&
      script.src &&
      !script.noModule &&
      /^(?:(?:text|application)\/javascript)?$/i.test(script.type)
    ) {
      await new Promise(resolve => {
        script.addEventListener('load', resolve, { once: true })
        script.addEventListener('error', resolve, { once: true })
        slot.replaceWith(script)
      })
    } else {
      slot.replaceWith(script)
    }
  }
  for (const [slot, script] of deferred) slot.replaceWith(script)
}

start().catch(() => {
  document.body.textContent =
    'RChat could not open private storage. Check that rchat-cli web is running, then reload.'
})
