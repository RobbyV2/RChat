// bun scripts/server_plugins.ts --help
import { spawnSync } from 'node:child_process'
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs'
import { dirname, join, relative, sep } from 'node:path'
import { parseArgs } from 'node:util'
import {
  directory,
  generated,
  inspect,
  localPath,
  lockfile,
  manifest,
  optional,
  parse,
  read,
  sha256,
  validateId,
  write,
  type Plugin,
} from './server_plugins_source'

const usage = `From the RChat checkout:
  bun scripts/server_plugins.ts new <name> [--path plugins/local/<name>]
  bun scripts/server_plugins.ts list [--json | --label]
  bun scripts/server_plugins.ts sync
  bun scripts/server_plugins.ts check [--plugin <id>]
  bun scripts/server_plugins.ts build [--release]`

type SetInfo = ReturnType<typeof inspect>
type Cargo = (args: string[]) => void

function create(root: string, name: string, path: string, plugins: Plugin[]) {
  if (plugins.length >= 128) throw new Error('Too many server plugins (limit 128)')
  if (!/^[a-z][a-z0-9_-]+$/.test(name)) throw new Error('Expected a lowercase plugin name')
  const id = validateId(
    name.replaceAll('-', '_'),
    plugins.map(p => p.id)
  )
  if (!localPath(path).startsWith('plugins/local/'))
    throw new Error('Create plugins under plugins/local/')
  const template = directory(root, 'templates/server-plugin')
  directory(template, 'src')
  const dest = join(root, path)
  const api = relative(dest, join(root, 'crates/server-api')).split(sep).join('/')
  const files = ['Cargo.toml', 'src/lib.rs', 'README.md'].map(file => {
    const content = read(join(template, file))
      .replaceAll('quiet_channels', id)
      .replaceAll('quiet-channels', name)
      .replaceAll('../../crates/server-api', api)
    return { file, content }
  })
  directory(root, dirname(path).split(sep).join('/'), true)
  mkdirSync(dest)
  mkdirSync(join(dest, 'src'))
  for (const { file, content } of files) writeFileSync(join(dest, file), content, { flag: 'wx' })
  const config = join(root, manifest)
  write(config, (optional(config) ?? '') + `\n[[plugin]]\npath = ${JSON.stringify(path)}\n`)
  console.log(`Created ${path} and added ${id} to ${manifest}`)
}

function report(plugins: Plugin[], json: boolean, label: boolean) {
  if (json) console.log(JSON.stringify(plugins, null, 2))
  else if (label)
    console.log(plugins.map(p => `${p.id}@${p.version}#${p.hash.slice(0, 16)}`).join(','))
  else if (!plugins.length) console.log('Stock server (no plugins)')
  else for (const p of plugins) console.log(`${p.id} ${p.version} ${p.tier} ${p.hash} ${p.source}`)
}

function pluginEntries(plugins: Plugin[]) {
  return plugins.map((p, i) => `        ("${p.id}", plug${i}::PLUGIN),`).join('\n')
}

// The isolated workspace has the API alone. The full launcher below starts
// the actual host, which also checks cross-plugin conflicts and engine manifests.
function registrationTest(plugins: Plugin[]) {
  return `#![forbid(unsafe_code)]

use rchat_server_api::{Kind, OnFail, Plugin, Registrar};

#[test]
fn handlers_register_together() {
    #[allow(deprecated)]
    let seal = rchat_server_api::seal::take_seal().expect("host seal");
    let plugins: &[(&'static str, &'static dyn Plugin)] = &[
${pluginEntries(plugins)}
    ];
    let mut replacements = std::collections::HashMap::new();
    for &(id, plugin) in plugins {
        let mut registrar = Registrar::__new(seal, id);
        plugin.register(&mut registrar).unwrap_or_else(|e| panic!("{id}: {}", e.0));
        let entries = registrar.__entries(seal);
        assert!(entries.len() <= 256, "{id}: too many handlers");
        for hook in entries {
            let label = hook.label();
            assert!((-100..=100).contains(&hook.priority), "{id}: invalid priority on {label}");
            match (hook.kind, hook.on_fail) {
                (_, OnFail::Allow) | (Kind::Narrow, OnFail::Deny) | (Kind::Before, OnFail::Refuse) => {}
                _ => panic!("{id}: invalid on_fail on {label}"),
            }
            if hook.kind == Kind::Replace {
                if let Some(other) = replacements.insert((hook.point, hook.major, hook.priority), id) {
                    panic!("{id} and {other} replace {label} at the same priority");
                }
            }
        }
    }
}
`
}

// Rust validates the actual constant exported by each crate, including cfg-selected
// macros. Looking for a plugin! invocation in source text would miss those cases.
function mainSource(plugins: Plugin[], api: string, alone: boolean) {
  const [major, minor] = api.split('.')
  const checks = plugins
    .map(
      (p, i) => `const _: () = {
    let meta = plug${i}::META;
    assert!(equal(meta.id, "${p.id}"), "${p.id}: plugin id does not match Cargo.toml");
    assert!(equal(meta.version, "${p.version}"), "${p.id}: version does not match Cargo.toml");
    assert!(meta.api.major == ${major} && meta.api.minor == ${minor}, "${p.id}: wrong server API");
};`
    )
    .join('\n')
  const prelude = `#![forbid(unsafe_code)]

const fn equal(left: &str, right: &str) -> bool {
    let (a, b) = (left.as_bytes(), right.as_bytes());
    if a.len() != b.len() { return false; }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] { return false; }
        i += 1;
    }
    true
}

${checks}
`
  if (alone)
    return prelude + '\nfn main() { let _: &dyn rchat_server_api::Plugin = plug0::PLUGIN; }\n'
  const metadata = plugins
    .map(
      p => `        BuildInfo {
            id: "${p.id}", version: "${p.version}", tier: "${p.tier}",
            hash: "${p.hash}", source: "${p.source}",
        },`
    )
    .join('\n')
  return (
    prelude +
    `
fn install() -> anyhow::Result<()> {
    use rchat_server::server_plugins::BuildInfo;
    let plugins: &[(&'static str, &'static dyn rchat_server_api::Plugin)] = &[
${pluginEntries(plugins)}
    ];
    let metadata = &[
${metadata}
    ];
    rchat_server::server_plugins::install_with_metadata(plugins, metadata)
}

#[test]
fn plugins_install_together() {
    install().expect("install server plugins");
    rchat_server::server_plugins::check_installed().expect("start server plugin handlers");
}

fn main() -> anyhow::Result<std::process::ExitCode> {
    install()?;
    rchat_server::cli::run(std::env::args_os().collect())
}
`
  )
}

function launcher(root: string, set: SetInfo, only?: Plugin) {
  const dir = directory(root, only ? `${generated}/alone/${only.id}` : generated, true)
  const path = (source: string) => relative(dir, join(root, source)).split(sep).join('/')
  const plugins = only ? [only] : set.plugins
  const deps: Record<string, unknown> = {
    'rchat-server-api': { path: path('crates/server-api'), version: '=' + set.api },
  }
  const bin = only ? 'check-plugin' : 'rchat-server'
  if (!only) {
    deps.anyhow = '1'
    deps['rchat-server'] = {
      path: path('apps/server'),
      version: '=' + set.server,
      features: ['server-plugins'],
    }
  }
  for (const [i, plugin] of plugins.entries()) {
    deps['plug' + i] = {
      package: plugin.name,
      version: '=' + plugin.version,
      path: path(plugin.source.slice('path:'.length)),
      features: plugin.features,
    }
  }
  const upstream = join(root, 'Cargo.toml')
  const profile = parse(read(upstream), upstream).profile
  const cargo = Bun.TOML.stringify({
    workspace: {},
    package: {
      name: only ? 'rchat-plugin-check' : 'rchat-server-plugged',
      version: '0.0.0',
      edition: '2024',
      publish: false,
      build: false,
      autolib: false,
      autobins: false,
      autotests: false,
    },
    bin: [{ name: bin, path: 'src/main.rs' }],
    ...(only && { test: [{ name: 'registration', path: 'src/registration.rs' }] }),
    dependencies: deps,
    ...(only || !profile ? {} : { profile }),
  })
  write(join(dir, 'Cargo.toml'), cargo + '\n')
  const src = directory(dir, 'src', true)
  write(join(src, 'main.rs'), mainSource(plugins, set.api, !!only))
  if (only) write(join(src, 'registration.rs'), registrationTest(plugins))
  return dir
}

// Preserve Cargo's native lock, with a one-line record of the local inputs that
// Cargo itself doesn't checksum. A sync explicitly accepts reviewed source changes.
function resolveLock(root: string, dir: string, set: SetInfo, run: Cargo, refresh: boolean) {
  const file = join(root, lockfile)
  const generatedLock = join(dir, 'Cargo.lock')
  const upstream = read(join(root, 'Cargo.lock'))
  const pin = (cargo: string) =>
    '# rchat-server-plugins-1 ' +
    JSON.stringify({ ...set, upstream: sha256(upstream), cargo: sha256(cargo) }) +
    '\n'
  const old = optional(file)
  if (!refresh && old !== undefined) {
    const cargo = old.slice(old.indexOf('\n') + 1)
    if (old !== pin(cargo) + cargo)
      throw new Error(`${lockfile} differs from the current build. Review changes, then run sync.`)
    write(generatedLock, cargo)
    return { cargo, pinned: old }
  }
  write(generatedLock, upstream)
  run(['tree', '--manifest-path', join(dir, 'Cargo.toml'), '--depth', '0', '--quiet'])
  const cargo = read(generatedLock)
  const packages = (lock: string) =>
    parse(lock, 'Cargo.lock').package as {
      name: string
      version: string
      source?: string
      checksum?: string
    }[]
  const key = (pkg: ReturnType<typeof packages>[number]) =>
    JSON.stringify([pkg.name, pkg.version, pkg.source, pkg.checksum])
  const known = new Set(packages(upstream).map(key))
  for (const pkg of packages(cargo)) {
    if (pkg.source && !known.has(key(pkg)))
      throw new Error(`Plugged build changed a pinned dependency: ${pkg.name} ${pkg.version}`)
  }
  return { cargo, pinned: pin(cargo) + cargo }
}

function checkAlone(root: string, set: SetInfo, plugin: Plugin, seed: string, run: Cargo) {
  const dir = launcher(root, set, plugin)
  write(join(dir, 'Cargo.lock'), seed)
  const args = ['--manifest-path', join(dir, 'Cargo.toml')]
  console.log(`Checking ${plugin.id} ${plugin.version} (${plugin.tier})`)
  run(['check', ...args])
  run(['rustc', ...args, '--locked', '-p', plugin.name, '--lib', '--', '-Funsafe_code'])
  run(['test', ...args, '--locked', '-p', plugin.name, '-p', 'rchat-plugin-check'])
}

export function execute(root: string, args: string[], cargo: Cargo) {
  const { positionals, values } = parseArgs({
    args,
    allowPositionals: true,
    options: {
      help: { type: 'boolean', short: 'h' },
      json: { type: 'boolean' },
      label: { type: 'boolean' },
      release: { type: 'boolean' },
      path: { type: 'string' },
      plugin: { type: 'string' },
    },
  })
  if (values.help) return console.log(usage)
  const [command, name] = positionals
  const valid: Record<string, string[]> = {
    list: ['json', 'label'],
    new: ['path'],
    sync: [],
    check: ['plugin'],
    build: ['release'],
  }
  if (
    !Object.hasOwn(valid, command) ||
    positionals.length !== (command === 'new' ? 2 : 1) ||
    Object.keys(values).some(key => !valid[command].includes(key)) ||
    (values.json && values.label)
  )
    throw new Error(usage)

  if (command !== 'list' && realpathSync(root).split(sep).includes('.build'))
    throw new Error('Run the plugin kit from a source checkout outside .build')
  const set = inspect(root)
  const { plugins } = set
  if (command === 'new') return create(root, name, values.path ?? `plugins/local/${name}`, plugins)
  if (command === 'list') return report(plugins, !!values.json, !!values.label)
  const selected = plugins.filter(p => values.plugin === undefined || p.id === values.plugin)
  if (values.plugin !== undefined && !selected.length)
    throw new Error(`Unknown plugin: ${values.plugin}`)

  const run: Cargo = args => cargo(['--offline', ...args])
  const release = values.release ? ['--release'] : []
  if (!plugins.length) {
    console.log('Stock server (no plugins)')
    if (command !== 'sync')
      run([command, '--locked', '-p', 'rchat-server', '--bin', 'server', ...release])
    return
  }
  const dir = launcher(root, set)
  const lock = resolveLock(root, dir, set, run, command === 'sync')
  if (command !== 'sync') {
    for (const plugin of selected) checkAlone(root, set, plugin, lock.cargo, run)
    const target = ['--locked', '--manifest-path', join(dir, 'Cargo.toml'), '--bin', 'rchat-server']
    run(['test', ...target])
    if (command === 'build') run(['build', ...target, ...release])
  }
  if (JSON.stringify(inspect(root)) !== JSON.stringify(set))
    throw new Error(
      'Plugin sources changed during the build. Discard the binary and run check again.'
    )
  write(join(root, lockfile), lock.pinned)
  if (command === 'sync') report(plugins, false, false)
}

if (import.meta.main) {
  try {
    const root = realpathSync(process.cwd())
    execute(root, process.argv.slice(2), args => {
      const result = spawnSync('cargo', args, { cwd: root, stdio: 'inherit' })
      if (result.error) throw result.error
      if (result.status !== 0) throw new Error(`cargo ${args.join(' ')} failed`)
    })
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error))
    process.exitCode = 1
  }
}
