import { writePluginPackage } from '@rchat/plugin/package_writer'

export const id = 'test-compiler'
const utf8 = (s: string) => new TextEncoder().encode(s)
export const library = {
  name: 'words',
  crateName: 'words',
  version: '1.2.3-beta.1',
  edition: '2024',
  manifestDir: 'vendor/words',
  src: 'vendor/words/src/lib.rs',
  crateType: 'lib',
  features: ['std'],
  deps: [],
  buildScript: { cfgs: ['portable'], env: [['WORDS_VERSION', '1']], outDir: 'generated/words' },
}
export const plugin = {
  name: 'plugin',
  crateName: 'plugin',
  version: '0.1.0',
  edition: '2024',
  manifestDir: '',
  src: 'src/lib.rs',
  crateType: 'cdylib',
  features: [],
  deps: [{ externName: 'words', crate: 0 }],
}
export const plan = {
  format: 'rchat-build-v0',
  toolchain: id,
  target: 'wasm32-wasip1',
  offline: true,
  problems: [],
  profile: { optLevel: 's', panic: 'abort', codegenUnits: 1, strip: 'symbols', lto: 'fat' },
  crates: [library, plugin],
}
export const zip = (overrides: Record<string, unknown> = {}, extra: Record<string, string> = {}) =>
  writePluginPackage(
    Object.entries({
      'rchat-build.json': JSON.stringify({ ...plan, ...overrides }),
      'src/lib.rs': 'pub fn main() {}',
      'vendor/words/src/lib.rs': 'pub fn word() {}',
      'generated/words/version.txt': '1',
      ...extra,
    }).map(([name, source]) => ({ name, body: utf8(source) }))
  )
