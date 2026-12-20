import { getBasePath } from '../basePath'

// A file the app itself ships (under `public/`), from where the app is served: no credentials,
// no other origin.
const assetResponse = async (path: string) => {
  if (!/^\/[\w./-]+$/.test(path) || path.includes('..') || path.startsWith('//'))
    throw new Error('Not a file of the app')
  const response = await fetch(`${getBasePath()}${path}`, { credentials: 'omit' })
  if (!response.ok) throw new Error(`The app file ${path} did not load`)
  return response
}

export const appAsset = async (path: string): Promise<Uint8Array> =>
  new Uint8Array(await (await assetResponse(path)).arrayBuffer())

// Compile the response once so workers can instantiate their own copy of the same module.
// Static servers that return a generic MIME type cannot stream WebAssembly.
export const appModule = async (path: string): Promise<WebAssembly.Module> => {
  const response = await assetResponse(path)
  if (WebAssembly.compileStreaming && response.headers.get('content-type') === 'application/wasm')
    return WebAssembly.compileStreaming(response)
  return WebAssembly.compile(await response.arrayBuffer())
}
