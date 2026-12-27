export interface BuiltFiles {
  sourceHash: string
  toolchain: string | null
  esbuild: string | null
  manifest: string
  files: Readonly<Record<string, string>>
}

// The caller supplies release inputs from a verified release, never BUILD.json.
// This comparison conveys no signature or authority to the locally built archive.
export function compareBuild(
  local: BuiltFiles,
  release: BuiltFiles | null,
  reproducible: ReadonlySet<string>
) {
  if (!release) return { kind: 'cant-compare', why: 'no-release' } as const
  if (local.sourceHash !== release.sourceHash)
    return { kind: 'cant-compare', why: 'source' } as const
  if (local.toolchain !== release.toolchain || local.esbuild !== release.esbuild)
    return { kind: 'cant-compare', why: 'builder' } as const
  if (local.toolchain !== null && !reproducible.has(local.toolchain))
    return { kind: 'cant-compare', why: 'not-reproducible' } as const
  const paths = new Set([...Object.keys(local.files), ...Object.keys(release.files)])
  const files = [...paths].filter(path => local.files[path] !== release.files[path]).sort()
  if (local.manifest !== release.manifest) files.unshift('manifest.json')
  return files.length ? ({ kind: 'differs', files } as const) : ({ kind: 'matches' } as const)
}
