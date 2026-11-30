// Runs the local web and API processes together. Each service has its own process group so
// stopping a recipe cleans up its children, including the server started by cargo run.
import { config } from '@dotenvx/dotenvx'
import { spawn, spawnSync } from 'node:child_process'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { wanted } from '../deploy/peer/server.mjs'

const [mode, server] = process.argv.slice(2)
if (mode !== 'dev' && !(mode === 'prod' && server)) throw Error('Expected dev or prod <server>')
// The Next.js convention probes several optional files. Errors in an existing file are fatal.
config({ convention: 'nextjs', strict: true, quiet: true, ignore: ['MISSING_ENV_FILE'] })
const web = join(import.meta.dir, '../apps/web')
const host = process.env.FRONTEND_HOST || '127.0.0.1'
const windows = process.platform === 'win32'
const jobs: { pid: number; exited: Promise<number> }[] = []
const interrupted = Promise.withResolvers<number>()
for (const signal of ['SIGINT', 'SIGTERM'] as const)
  process.on(signal, () => interrupted.resolve(0))

function start(label: string, command: string[], cwd = process.cwd(), env = process.env) {
  const child = spawn(command[0], command.slice(1), {
    cwd,
    env,
    detached: !windows,
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  for (const [input, output] of [
    [child.stdout, process.stdout],
    [child.stderr, process.stderr],
  ] as const)
    createInterface({ input, crlfDelay: Infinity }).on('line', line =>
      output.write(`[${label}] ${line}\n`)
    )
  const exited = new Promise<number>(resolve => {
    child.once('error', error => {
      process.stderr.write(`[${label}] ${error.message}\n`)
      resolve(1)
    })
    child.once('close', code => resolve(code ?? 1))
  })
  jobs.push({ pid: child.pid ?? 0, exited })
}

function stop(signal: NodeJS.Signals) {
  for (const { pid } of jobs) {
    if (!pid) continue
    if (windows) {
      spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { windowsHide: true })
    } else {
      try {
        process.kill(-pid, signal)
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ESRCH') throw error
      }
    }
  }
}

try {
  if (mode === 'dev') {
    start(
      'WEB',
      [
        Bun.which('node') ?? process.execPath,
        Bun.resolveSync('next/dist/bin/next', web),
        'dev',
        '-H',
        host,
      ],
      web
    )
    start('RUST', ['cargo', 'run', '--bin', 'server'])
  } else {
    start(
      'WEB',
      [process.execPath, join(web, '.next/standalone/apps/web/server.js')],
      process.cwd(),
      { ...process.env, HOSTNAME: host }
    )
    start('RUST', [server])
  }
  if (wanted(process.env)) start('PEER', [process.execPath, 'deploy/peer/server.mjs'])
  process.exitCode = await Promise.race([interrupted.promise, ...jobs.map(job => job.exited)])
} finally {
  stop('SIGTERM')
  const force = setTimeout(() => stop('SIGKILL'), 5000)
  try {
    await Promise.all(jobs.map(job => job.exited))
  } finally {
    clearTimeout(force)
  }
}
