// Only the current module is registered. Self-import gives us its actual
// namespace (including a bundled SDK default export) without rewriting JS.
import * as __rchatWorker from 'worker.js'
const __rchatRun = (() => {
  const send = globalThis.host
  delete globalThis.host
  delete globalThis.log
  const { plugin, hash, input } = send('start', null)
  globalThis.self = globalThis

  // QuickJS has typed arrays and URI codecs but no browser text codecs.
  globalThis.TextEncoder = class {
    encode(text = '') {
      const bytes = encodeURIComponent(text).replace(/%([\da-f]{2})/gi, (_, hex) =>
        String.fromCharCode(parseInt(hex, 16))
      )
      return Uint8Array.from(bytes, c => c.charCodeAt(0))
    }
  }
  globalThis.TextDecoder = class {
    constructor(label = 'utf-8') {
      if (!/^utf-?8$/i.test(label)) throw Error()
    }
    decode(bytes = []) {
      let text = ''
      for (const b of new Uint8Array(bytes)) text += '%' + b.toString(16).padStart(2, '0')
      return decodeURIComponent(text)
    }
  }

  function messages(target) {
    let listener
    target.onmessage = null
    target.addEventListener = (type, f) => {
      if (type !== 'message' || listener) throw Error()
      listener = f
    }
    target.removeEventListener = (type, f) => {
      if (type === 'message' && listener === f) listener = undefined
    }
    return () => listener ?? target.onmessage
  }
  const startup = messages(globalThis)
  async function dispatch(open) {
    let active = false,
      reply
    const port = {
      start() {},
      postMessage(bytes) {
        if (!active || reply || !(bytes instanceof Uint8Array)) throw Error()
        reply = bytes.slice()
      },
    }
    const receive = messages(port)
    await open.call(globalThis, {
      data: { type: 'rchat-port', version: 1, plugin: { id: plugin.id, hash }, port },
      ports: [port],
    })
    if (typeof receive() !== 'function') throw Error()
    if (input === null) return null

    // packages/plugin/src/protocol.ts, version 1. One JSON request, no parts.
    const encoder = new globalThis.TextEncoder()
    const body = encoder.encode(JSON.stringify(input))
    const data = new Uint8Array(23 + body.length)
    data.set([1, 11])
    const view = new DataView(data.buffer)
    view.setUint32(2, 1)
    view.setUint32(6, body.length)
    data.set(encoder.encode('cli.message'), 12)
    data.set(body, 23)
    active = true
    await receive().call(port, { data })
    active = false
    const header = new DataView(reply.buffer, reply.byteOffset, reply.byteLength)
    const utf8 = new globalThis.TextDecoder()
    if (
      reply.length > 1024 * 1024 ||
      reply[0] !== 1 ||
      reply[1] !== 5 ||
      header.getUint32(2) !== 1 ||
      header.getUint32(6) !== reply.length - 17 ||
      header.getUint16(10) ||
      utf8.decode(reply.subarray(12, 17)) !== 'reply'
    )
      throw Error()
    const answer = JSON.parse(utf8.decode(reply.subarray(17)))
    if (answer?.ok !== true) throw Error()
    return answer.value
  }

  return async worker => {
    let output = null
    if (startup()) {
      output = await dispatch(startup())
    } else {
      const definition = worker.default ?? worker
      const context = Object.freeze({ plugin })
      if (typeof definition.activate === 'function') await definition.activate(context)
      const handler = definition.onMessage ?? worker.onMessage
      if (typeof handler !== 'function' && typeof definition.activate !== 'function') throw Error()
      if (input !== null) output = await handler.call(definition, input, context)
    }
    if (input !== null && typeof output !== 'string') throw Error()
    send('reply', output)
  }
})()

// RCHAT_WORKER_SOURCE

await __rchatRun(__rchatWorker)
