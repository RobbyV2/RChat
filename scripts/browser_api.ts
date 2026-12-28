// The browser chooses a representation for each operation independently.
// Playwright's built-in JSON helpers only handle the legacy representation.
import type { APIResponse, Request, Response } from 'playwright-core'
import { fileURLToPath } from 'node:url'

// The server's OIDC test starts its .mjs callback with Node. Use the workspace
// resolver there for the web codec's extensionless TypeScript imports.
async function loadCodec() {
  if (process.versions.bun) return import('../apps/web/app/lib/api/protobuf')
  const { runnerImport } = await import('vite')
  const path = fileURLToPath(new URL('../apps/web/app/lib/api/protobuf.ts', import.meta.url))
  return (await runnerImport<typeof import('../apps/web/app/lib/api/protobuf')>(path)).module
}

const { decode, MEDIA_TYPE } = await loadCodec()

const binary = (message: Request | Response | APIResponse) =>
  message.headers()['content-type']?.split(';', 1)[0].trim().toLowerCase() === MEDIA_TYPE

export function requestBody<T>(request: Request): T {
  return (binary(request) ? decode(request.postDataBuffer()!) : request.postDataJSON()) as T
}

export async function responseBody<T>(response: Response | APIResponse): Promise<T> {
  return (binary(response) ? decode(await response.body()) : await response.json()) as T
}
