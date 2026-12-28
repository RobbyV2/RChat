import { fileURLToPath } from 'node:url'

// Component bundles may import the vintage stylesheet. Its fonts are public
// URLs on the web host, so Bun must leave them for the browser to resolve.
export async function browserFixture(name: string) {
  const entry = new URL(`../apps/web/app/lib/__tests__/browser/${name}.tsx`, import.meta.url)
  const bundle = await Bun.build({
    entrypoints: [fileURLToPath(entry)],
    target: 'browser',
    external: ['/fonts/*'],
    define: { 'process.env.NODE_ENV': '"production"', 'process.env': '{}' },
  })
  const js = bundle.outputs.find(file => file.path.endsWith('.js'))
  if (!bundle.success || !js) throw new AggregateError(bundle.logs, `Cannot build ${name} fixture`)
  return js.text()
}
