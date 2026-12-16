import { getBasePath } from '../basePath'

// A file the app itself ships (under `public/`), from where the app is served: no credentials,
// no other origin.
export const appAsset = async (path: string): Promise<Uint8Array> => {
  if (!/^\/[\w./-]+$/.test(path) || path.includes('..') || path.startsWith('//'))
    throw new Error('Not a file of the app')
  const response = await fetch(`${getBasePath()}${path}`, { credentials: 'omit' })
  if (!response.ok) throw new Error(`The app file ${path} did not load`)
  return new Uint8Array(await response.arrayBuffer())
}
