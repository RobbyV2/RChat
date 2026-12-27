// A self-contained module for the worker.js part. A blob worker can't resolve bare
// SDK imports. This adapter handles the two JSON-only operations of protocol v1.
// The compiler never imports this module or instantiates its output.
export const rustWorker = String.raw`
const encoder = new TextEncoder()
const decoder = new TextDecoder('utf-8', {fatal:true})
const limit = 128 * 1024
function reply(port, id, body) {
  const data = encoder.encode(JSON.stringify(body))
  const bytes = new Uint8Array(17 + data.length)
  bytes.set([1,5])
  const view = new DataView(bytes.buffer)
  view.setUint32(2,id)
  view.setUint32(6,data.length)
  bytes.set(encoder.encode('reply'),12)
  bytes.set(data,17)
  port.postMessage(bytes,[bytes.buffer])
}
async function load(bytes) {
  let wasm
  const memory = () => new DataView(wasm.memory.buffer)
  const sizes = (n,size) => {
    memory().setUint32(n,0,true)
    memory().setUint32(size,0,true)
    return 0
  }
  const result = await WebAssembly.instantiate(bytes, {
    rchat: { host_log() {}, log() {} },
    wasi_snapshot_preview1: {
      args_sizes_get:sizes, environ_sizes_get:sizes, args_get:()=>0, environ_get:()=>0,
      sched_yield:()=>0,
      fd_write:()=>8,
      proc_exit() { throw new Error('Plugin exited.') },
      random_get(p,n) {
        if (n<0 || n>65536) return 28
        crypto.getRandomValues(new Uint8Array(wasm.memory.buffer,p,n))
        return 0
      },
      clock_time_get(id,precision,p) {
        memory().setBigUint64(p,BigInt(Math.round((id===0?Date.now():performance.now())*1e6)),true)
        return 0
      }
    },
  })
  wasm = result.instance.exports
  wasm._initialize?.()
  if (wasm.rchat_plugin_abi() !== 1) throw new Error('Unsupported plugin ABI.')
  if (wasm.rchat_activate?.()) throw new Error('Rust plugin activation failed.')
  return (body,id) => {
    const input = encoder.encode(typeof body === 'string' ? body : JSON.stringify(body))
    if (input.length>limit) throw new Error('Plugin input is too large.')
    const ptr = wasm.rchat_alloc(input.length)
    if (!ptr) throw new Error('Plugin allocation failed.')
    try {
      new Uint8Array(wasm.memory.buffer,ptr,input.length).set(input)
      if (wasm.rchat_on_message) {
        const packed = BigInt.asUintN(64,wasm.rchat_on_message(ptr,input.length))
        const out = Number(packed >> 32n)
        const length = Number(packed & 0xffffffffn)
        if (length>limit) throw new Error('Plugin output is too large.')
        const text = decoder.decode(new Uint8Array(wasm.memory.buffer,out,length))
        if (out && out!==ptr) wasm.rchat_free?.(out,length)
        return text
      }
      // The current Rust SDK returns repr(C) DispatchResult indirectly on wasm32.
      if (wasm.rchat_dispatch.length === 3) {
        const result = wasm.rchat_alloc(8)
        if (!result) throw new Error('Plugin allocation failed.')
        try {
          wasm.rchat_dispatch(result,ptr,input.length)
          return {status:memory().getUint32(result,true), length:memory().getUint32(result+4,true)}
        } finally { wasm.rchat_free(result,8) }
      }
      return wasm.rchat_dispatch(1,BigInt(id),ptr,input.length)
    } finally { wasm.rchat_free?.(ptr,input.length) }
  }
}
globalThis.onmessage = ({data:{port,wasm}}) => {
  globalThis.onmessage = null
  let dispatch
  port.onmessage = async ({data}) => {
    const header = new DataView(data.buffer,data.byteOffset,data.byteLength)
    const id = header.getUint32(2)
    try {
      if (data[0]!==1 || header.getUint16(10)!==0 ||
        data.length!==12+data[1]+header.getUint32(6)) throw new Error('Invalid plugin request.')
      const op=decoder.decode(data.subarray(12,12+data[1]))
      if (op==='rust.activate' && !dispatch) {
        dispatch = await load(wasm)
        return reply(port,id,{ok:true,value:1})
      }
      if (op!=='rust.message' || !dispatch) throw new Error('Unknown Rust plugin operation.')
      const body=JSON.parse(decoder.decode(data.subarray(12+data[1])))
      reply(port,id,{ok:true,value:dispatch(body,id)})
    } catch (error) {
      reply(port,id,{ok:false,error:String(error).slice(0,512)})
    }
  }
}
`
