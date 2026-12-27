import { writePluginPackage } from '@rchat/plugin/package_writer'
import {
  installedRustBytes,
  installRustToolchain,
  loadRustToolchain,
  restoreRustToolchain,
  uninstallRustToolchain,
} from '../../plugins/build/toolchain'
import { prepareRustPlugin } from '../../plugins/build/rust'
import { probeRustBuilder } from '../../plugins/build/builder'
import { activatePlugin } from '../../plugins/host'
import { inspectServices } from '../../plugins/package'
import { publicSuffixes } from '../../plugins/perm_text'
import { readArchive } from '../../packages/archive'
import { digestHex } from '../../sha256'

declare const __PLUGIN_SDK_SOURCE__: string

const noStd = `#![no_std]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { core::arch::wasm32::unreachable() }
#[unsafe(no_mangle)]
pub extern "C" fn rchat_plugin_abi() -> u32 { 1 }
static mut INPUT: [u8; 1024] = [0; 1024];
#[unsafe(no_mangle)]
pub extern "C" fn rchat_alloc(len:usize) -> *mut u8 {
  if len>1024 { return core::ptr::null_mut(); }
  core::ptr::addr_of_mut!(INPUT).cast()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rchat_on_message(ptr:*mut u8,len:usize) -> u64 {
  unsafe { core::slice::from_raw_parts_mut(ptr,len) }.make_ascii_uppercase();
  ((ptr as u64)<<32) | len as u64
}`

const vendored = (toolchain: string, letter: string) => {
  const common = { edition: '2024', version: '1.0.0', features: [] }
  const plan = {
    format: 'rchat-build-v0',
    toolchain,
    target: 'wasm32-wasip1',
    offline: true,
    problems: [],
    profile: { optLevel: 's', panic: 'abort', codegenUnits: 1, strip: 'symbols' },
    crates: [
      {
        ...common,
        name: 'letters',
        crateName: 'letters',
        src: 'vendor/letters/src/lib.rs',
        manifestDir: 'vendor/letters',
        crateType: 'lib',
        deps: [],
      },
      {
        ...common,
        name: 'demo',
        crateName: 'demo',
        src: 'src/lib.rs',
        manifestDir: '',
        crateType: 'cdylib',
        deps: [{ externName: 'letters', crate: 0 }],
      },
    ],
  }
  const source = noStd
    .slice(noStd.indexOf('#[unsafe(no_mangle)]'))
    .replace(
      'unsafe { core::slice::from_raw_parts_mut(ptr,len) }.make_ascii_uppercase();',
      'let s=String::from(letters::letter()); unsafe { ptr.write(s.as_bytes()[0]) };'
    )
  return writePluginPackage(
    Object.entries({
      'rchat-build.json': JSON.stringify(plan),
      'src/lib.rs': source,
      'vendor/letters/src/lib.rs': `pub fn letter() -> &'static str { "${letter}" }`,
    }).map(([name, value]) => ({ name, body: new TextEncoder().encode(value) }))
  )
}

const files = document.querySelector<HTMLInputElement>('input')!
const button = document.querySelector('button')!
const output = document.querySelector('pre')!
const log = (line: string) => {
  console.log(line)
  output.textContent += line + '\n'
}
const details = { id: 'rust-test', name: 'Rust test', version: '1.0.0' }
button.disabled = false
button.onclick = async () => {
  button.disabled = true
  try {
    await probeRustBuilder(new AbortController().signal)
    log('Builder available')
  } catch (error) {
    log('Failed ' + String(error))
  }
}
const main = async () => {
  const selected = Array.from(files.files!)
  const pin = location.hash.slice(1)
  const signal = new AbortController().signal
  const selectedToolchain = await loadRustToolchain(selected.slice(0, 3), pin, signal, log)
  log('Installing toolchain in OPFS')
  await installRustToolchain(selectedToolchain, signal)
  const stored = await installedRustBytes()
  if (!stored) throw new Error('Toolchain was not installed.')
  log('Installed ' + stored + ' bytes in OPFS')
  const toolchain = await restoreRustToolchain(pin, signal)
  const cases: [string | Uint8Array, string | null][] = [
    [noStd, 'cancel'],
    [noStd, 'HI :WAVE: THERE :WAVE: :TADA:'],
    [__PLUGIN_SDK_SOURCE__, '{"status":0,"length":0}'],
    [vendored(toolchain.id, 'A'), 'Ai :wave: there :wave: :tada:'],
    [vendored(toolchain.id, 'A'), 'Ai :wave: there :wave: :tada:'],
    [vendored(toolchain.id, 'A'), 'Ai :wave: there :wave: :tada:'],
    [vendored(toolchain.id, 'B'), 'Bi :wave: there :wave: :tada:'],
    ['fn broken( -> {}', null],
  ]
  const fixtures: Record<string, string> = {
    'plugin-nostd.zip': 'HI :WAVE: THERE :WAVE: :TADA: words=5',
    'plugin-std.zip': 'hi [emoji:wave] there [emoji:wave] [emoji:tada] (tadax1,wavex2)',
    'plugin-json.zip':
      '{"longest":":tada:","ratio":0.1724137931034483,"text":"hi :wave: there :wave: :tada:","words":5}',
  }
  for (const file of selected.slice(3)) {
    if (!Object.hasOwn(fixtures, file.name)) throw new Error('Unknown browser fixture.')
    cases.push([new Uint8Array(await file.arrayBuffer()), fixtures[file.name]])
  }
  let index = 0
  const next = async () => {
    if (index === cases.length) {
      // A changed copy on disk must never become a compiler.
      const dir = await (
        await navigator.storage.getDirectory()
      ).getDirectoryHandle('rchat-plugin-rust-v1')
      const writer = await (await dir.getFileHandle('rustc.wasm')).createWritable()
      await writer.write(new Uint8Array([123]))
      await writer.truncate(toolchain.rustc.size)
      await writer.close()
      const changed = await restoreRustToolchain(pin, signal).catch(error => String(error))
      if (typeof changed !== 'string' || !changed.includes('hash differs'))
        throw new Error('Installed compiler tampering passed.')
      await uninstallRustToolchain()
      if ((await installedRustBytes()) !== null) throw new Error('Uninstall failed.')
      log('Restored, detected tampering, and uninstalled')
      return log('Passed')
    }
    const [source, expected] = cases[index]
    const project = await prepareRustPlugin(source, toolchain)
    button.onclick = async () => {
      button.disabled = true
      try {
        const started = performance.now()
        const controller = new AbortController()
        const result = await project
          .build(details, controller.signal, line => {
            log(line)
            if (expected === 'cancel' && line.startsWith('Compiling ')) controller.abort()
          })
          .catch(error => {
            if (
              expected === 'cancel' &&
              controller.signal.aborted &&
              String(error).includes('cancelled')
            )
              return null
            if (expected === null && /error:|error\[/.test(String(error))) return null
            throw error
          })
        if (result) {
          if (expected === null) throw new Error('Invalid source unexpectedly compiled.')
          if (result.comparison.kind !== 'cant-compare')
            throw new Error('Unverified release comparison.')
          const parts = await readArchive(result.package, {
            entries: 4,
            packed: 2 ** 24,
            unpacked: 2 ** 24,
            maxFile: () => 2 ** 24,
          })
          if (digestHex(parts.get('plugin.wasm')!) !== result.wasmHash)
            throw new Error('Package output mismatch.')
          const plugin = await inspectServices(result.package, {
            source: null,
            appVersion: '1.0.0',
            hooks: new Set(),
            blockedKeys: new Set(),
            sharedHost: publicSuffixes(['com']),
          })
          if (plugin.signer !== null) throw new Error('Local package unexpectedly signed.')
          const active = await activatePlugin(result.package, plugin)
          try {
            const value = await active.runtime.call('rust.message', 'hi :wave: there :wave: :tada:')
            const response = typeof value === 'string' ? value : JSON.stringify(value)
            if (response !== expected) throw new Error('Unexpected result ' + response)
            const imports = WebAssembly.Module.imports(
              await WebAssembly.compile(result.wasm.slice())
            ).map(i => i.module + '.' + i.name)
            log(
              result.wasm.byteLength +
                ' bytes · ' +
                Math.round(performance.now() - started) +
                ' ms · ' +
                (imports.join(', ') || 'no imports') +
                ' · ' +
                response
            )
          } finally {
            active.close()
          }
        } else log(expected === 'cancel' ? 'Cancelled build.' : 'Compiler refused invalid source.')
        if (index === 4) {
          const dir = await (
            await navigator.storage.getDirectory()
          ).getDirectoryHandle('rchat-plugin-rust-v1')
          const deps = await dir.getDirectoryHandle('dependencies')
          const [key] = await Array.fromAsync(deps.keys())
          if (!key) throw new Error('Missing OPFS dependency.')
          const writer = await (await deps.getFileHandle(key)).createWritable()
          await writer.write(new Uint8Array([1, 2, 3]))
          await writer.close()
          log('Changed cached dependency to check recovery')
        }
        index++
        await next()
      } catch (error) {
        log('Failed ' + String(error))
      }
    }
    button.disabled = false
  }
  await next()
}
files.onchange = () => void main().catch(error => log('Failed ' + String(error)))
