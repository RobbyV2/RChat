interface Release {
  channel: 'stable' | 'weekly'
  repo: string
  tag: string
  version: string
}

export function packagesFor(
  manifest: unknown,
  release: Release
): Array<{ name: string; signature: string }>
export function verifyManifest(dir: string, pubkey: string, release: Release): Promise<void>
export function verifyPackage(
  path: string,
  signature: string,
  pubkey: string,
  version: string,
  signedName: string
): Promise<void>
