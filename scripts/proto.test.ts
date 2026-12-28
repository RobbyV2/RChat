import { describe, expect, setDefaultTimeout, test } from 'bun:test'
import { createHash } from 'node:crypto'
import {
  cpSync,
  existsSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, relative } from 'node:path'

setDefaultTimeout(120_000)

const root = join(import.meta.dir, '..')
const proto = join(root, 'proto')
const pkg = join(proto, 'rchat/fed/v1')
const baselines = join(proto, 'baseline')
const gen = join(root, 'apps/web/app/lib/fed/gen')
const GEN_OUT = 'apps/web/app/lib/fed/gen'

// The buf launcher and the generator are scripts with a node shebang; bun runs both, so node
// isn't needed. The template starts the generator with `bun`, found through PATH.
const buf = (args: string[], cwd = proto) => {
  const run = Bun.spawnSync(
    [process.execPath, join(root, 'node_modules/@bufbuild/buf/bin/buf'), ...args],
    {
      cwd,
      stdout: 'pipe',
      stderr: 'pipe',
      env: { ...process.env, PATH: `${dirname(process.execPath)}:${process.env.PATH ?? ''}` },
    }
  )
  return { code: run.exitCode, out: `${run.stdout}${run.stderr}` }
}

const files = (dir: string) =>
  readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter(entry => entry.isFile())
    .map(entry => relative(dir, join(entry.parentPath, entry.name)).replaceAll('\\', '/'))
    .sort()

const schemas = () => files(join(proto, 'rchat')).map(name => `rchat/${name}`)

// A fresh generation of `input` (the schema itself, or a changed copy), compared with the
// committed files: the names of the files that differ or exist on one side only.
const stale = (input: string) =>
  scratch(dir => {
    expect(buf(['generate', input, '-o', join(dir, 'proto')])).toEqual({ code: 0, out: '' })
    const fresh = join(dir, GEN_OUT)
    const names = [...new Set([...files(fresh), ...files(gen)])].sort()
    const read = (base: string, name: string) =>
      existsSync(join(base, name)) ? readFileSync(join(base, name)) : null
    return names.filter(name => {
      const [a, b] = [read(fresh, name), read(gen, name)]
      return a === null || b === null || !a.equals(b)
    })
  })

const scratch = <T>(use: (dir: string) => T): T => {
  const dir = mkdtempSync(join(tmpdir(), 'rchat-proto-'))
  try {
    return use(dir)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

const sha256 = (path: string) => createHash('sha256').update(readFileSync(path)).digest('hex')

// The first version of the schema, byte for byte.
const FIRST_VERSION: Record<string, string> = {
  'call.proto': '08dded86668a107f71db18861432b95a7672cbefbf1d05a27e2695aa07c512b6',
  'directory.proto': '32f639023643bd2260ce25586a44a2be710e7f363f7adf0e51609db4cffc065d',
  'instance.proto': '3b613ebc5489b15aeaa2a0afc4437b09388fbd4b41b9da554e64039f992e1e4d',
  'invites.proto': '92e0e0db080cab120b050ea4e90ef35aa465b293d7215125c21ea1c332dd36ad',
  'letters.proto': 'e7a11534b9b366ebe20e5d8288375eefbe20e5881396bc5998f12f9f3e613883',
  'profiles.proto': 'dcb9407be9f7d55540ca3fb7f1839aac7e3ef837b2bc478bef646c9e2c539cab',
  'reports.proto': '41b0ab56f1d77772cf5b182dcd22c5409bb8ceb4de688d06c84fad93f7b55ed4',
}

const SERVICES: Record<string, string[]> = {
  AppsService: [
    'Open',
    'Page',
    'Write',
    'Run',
    'Signal',
    'DocState',
    'DocEdit',
    'Subscribe',
    'Push',
    'Revoked',
  ],
  LinksService: ['Offer', 'Describe', 'Accept', 'Pause', 'Send', 'End'],
  DirectoryService: ['Search'],
  InstanceService: ['Hello'],
  InvitesService: ['Preview', 'Icon'],
  LettersService: ['Deliver', 'PutObjects', 'Pull', 'PullFile', 'GetKey'],
  PostsService: ['Read'],
  ProfilesService: ['Get', 'Avatar'],
  ReportsService: ['Forward'],
  ServersService: ['Join', 'Leave', 'Call', 'Upload', 'Media', 'Realtime', 'People', 'Bind'],
  ServerEventsService: ['Push', 'Notice'],
  RoomsService: [
    'Offer',
    'Heads',
    'Want',
    'Push',
    'Content',
    'File',
    'Checkpoint',
    'Realtime',
    'Custody',
    'Leave',
  ],
}

type Image = {
  file: {
    name: string
    package: string
    syntax?: string
    messageType?: { name: string; field?: { name: string }[] }[]
    service?: { name: string; method?: { name: string }[] }[]
  }[]
}

const image = (): Image =>
  scratch(dir => {
    const out = join(dir, 'image.json')
    const built = buf(['build', '-o', out])
    expect(built).toEqual({ code: 0, out: '' })
    return JSON.parse(readFileSync(out, 'utf8')) as Image
  })

describe('protocol schemas', () => {
  test('the workspace holds the schema files and nothing else', () => {
    expect(readdirSync(proto).sort()).toEqual(
      [...(existsSync(baselines) ? ['baseline'] : []), 'buf.gen.yaml', 'buf.yaml', 'rchat'].sort()
    )
    for (const name of schemas()) expect(name).toMatch(/^rchat\/[a-z0-9]+\/v1\/[a-z0-9_]+\.proto$/)
    expect(readdirSync(pkg).sort()).toEqual(
      [
        'app_data.proto',
        'apps.proto',
        'posts.proto',
        'relay.proto',
        'servers.proto',
        'rooms.proto',
        ...Object.keys(FIRST_VERSION),
      ].sort()
    )
  })

  test('buf lint passes with the STANDARD rules', () => {
    expect(readFileSync(join(proto, 'buf.yaml'), 'utf8')).toContain('STANDARD')
    expect(buf(['lint'])).toEqual({ code: 0, out: '' })
  })

  test('buf lint is on: a service not named *Service fails', () => {
    scratch(dir => {
      cpSync(proto, dir, { recursive: true })
      const file = join(dir, 'rchat/fed/v1/apps.proto')
      writeFileSync(file, readFileSync(file, 'utf8').replace('service AppsService', 'service Apps'))
      const run = buf(['lint'], dir)
      expect(run.code).not.toBe(0)
      expect(run.out).toContain('should be suffixed with "Service"')
    })
  })

  test('every proto3 package matches its versioned directory', () => {
    for (const file of image().file) {
      expect({ name: file.name, package: file.package, syntax: file.syntax }).toEqual({
        name: file.name,
        package: file.name.split('/').slice(0, -1).join('.'),
        syntax: 'proto3',
      })
    }
  })

  test('the federation services and their methods', () => {
    const services = Object.fromEntries(
      image()
        .file.filter(file => file.package === 'rchat.fed.v1')
        .flatMap(file => file.service ?? [])
        .map(service => [service.name, (service.method ?? []).map(method => method.name)])
    )
    expect(services).toEqual(SERVICES)
  })

  test('every public socket variant has a typed case, including nested actions and refusals', () => {
    const { schemas: api } = JSON.parse(
      readFileSync(join(root, 'assets/openapi.json'), 'utf8')
    ).components
    const messages = image()
      .file.filter(f => f.package === 'rchat.realtime.v1')
      .flatMap(f => f.messageType ?? [])
    type Variant = { properties?: Record<string, { enum?: string[] }>; allOf?: Variant[] }
    const check = (name: string, wire: string, controls: string[] = [], key = 'type') => {
      const tagged = api[name].oneOf.map(
        (variant: Variant) =>
          (variant.allOf ?? [variant]).find(part => part.properties?.[key]?.enum)?.properties?.[key]
            ?.enum?.[0]
      )
      const cases = messages.find(m => m.name === wire)?.field?.map(f => f.name)
      expect(cases?.sort()).toEqual([...tagged, ...controls].sort())
    }
    check('ClientMsg', 'ClientFrame', ['group_ready', 'group_fallback', 'widget_auth'])
    check('WsEvent', 'ServerFrame', [
      'hello',
      'placement_changed',
      'reconnect',
      'trust_low',
      'widget_ready',
      'widget_refresh',
      'widget_mutes',
    ])
    check('VoiceStageAction', 'VoiceStageAction', [], 'action')
    check('RefusedRequest', 'RefusedRequest')
  })

  test('buf breaking follows the evolution rules: a field is added freely, removed only with its number and name reserved, and never renumbered or retyped', () => {
    scratch(dir => {
      const before = join(dir, 'before.binpb')
      expect(buf(['build', '-o', before])).toEqual({ code: 0, out: '' })
      const copy = join(dir, 'proto')
      cpSync(proto, copy, { recursive: true })
      const file = join(copy, 'rchat/fed/v1/call.proto')
      const text = readFileSync(file, 'utf8')
      const STAMP = '  bytes stamp = 12;\n'
      expect(text).toContain(STAMP)
      const change = (from: string, to: string) => {
        writeFileSync(file, text.replace(from, to))
        return buf(['breaking', '--against', before], copy)
      }
      const taken = { code: 0, out: '' }

      expect(change(STAMP, `${STAMP}  bytes added = 13;\n`)).toEqual(taken)
      expect(change(STAMP, '  reserved 12;\n  reserved "stamp";\n')).toEqual(taken)

      const refused: [string, string, string][] = [
        ['removed with nothing reserved', '', 'stamp'],
        ['removed with only the number reserved', '  reserved 12;\n', 'without reserving the name'],
        [
          'removed with only the name reserved',
          '  reserved "stamp";\n',
          'without reserving the number',
        ],
        ['renumbered', '  bytes stamp = 13;\n', 'stamp'],
        ['retyped', '  string stamp = 12;\n', 'stamp'],
        ['renamed', '  bytes stamps = 12;\n', 'stamp'],
        ['made repeated', '  repeated bytes stamp = 12;\n', 'stamp'],
      ]
      for (const [what, to, says] of refused) {
        const run = change(STAMP, to)
        expect({ what, refused: run.code !== 0, says: run.out.includes(says) }).toEqual({
          what,
          refused: true,
          says: true,
        })
      }
    })
    const rules = readFileSync(join(proto, 'buf.yaml'), 'utf8')
    expect(rules.slice(rules.indexOf('breaking:'))).toBe(
      [
        'breaking:',
        '  use:',
        '    - FILE',
        '    - FIELD_NO_DELETE_UNLESS_NUMBER_RESERVED',
        '    - FIELD_NO_DELETE_UNLESS_NAME_RESERVED',
        '  except:',
        '    - FIELD_NO_DELETE',
        '',
      ].join('\n')
    )
  })
})

describe('generated TypeScript', () => {
  test('one committed file per schema file', () => {
    expect(files(gen)).toEqual(
      schemas()
        .map(name => name.replace(/\.proto$/, '_pb.ts'))
        .sort()
    )
  })

  test('the committed files are a fresh generation of the schema, byte for byte', () => {
    expect(stale(proto)).toEqual([])
  })

  test('a schema change without a new generation is caught', () => {
    scratch(dir => {
      cpSync(proto, dir, { recursive: true })
      const file = join(dir, 'rchat/fed/v1/call.proto')
      const text = readFileSync(file, 'utf8')
      writeFileSync(
        file,
        text.replace('bytes stamp = 12;', 'bytes stamp = 12;\n  bytes added = 13;')
      )
      expect(stale(dir)).toEqual(['rchat/fed/v1/call_pb.ts'])
      writeFileSync(file, text)
      writeFileSync(
        join(dir, 'rchat/fed/v1/moves.proto'),
        'syntax = "proto3";\npackage rchat.fed.v1;\n'
      )
      expect(stale(dir)).toEqual(['rchat/fed/v1/moves_pb.ts'])
    })
  })
})

// Until a release commits its image, the schema is held to its first version by hash. From then
// on, `buf breaking` against every committed image governs it.
if (existsSync(baselines)) {
  describe('against the release baselines', () => {
    const images = readdirSync(baselines).filter(name => name.endsWith('.binpb'))
    test('the baseline folder holds at least one image', () => {
      expect(images.length).toBeGreaterThan(0)
    })
    for (const name of images) {
      test(`nothing breaks ${name}`, () => {
        expect(buf(['breaking', '--against', join(baselines, name)])).toEqual({ code: 0, out: '' })
      })
    }
  })
} else {
  describe('before the first release baseline', () => {
    for (const [name, hash] of Object.entries(FIRST_VERSION)) {
      test(`${name} is the first version's file`, () => {
        expect(sha256(join(pkg, name))).toBe(hash)
      })
    }
  })
}
