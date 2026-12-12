import { readStart } from '../api/read_start'
import { ready } from '../crypto/load'
import { keyOk, verifyUnder } from '../crypto/sig'
import { described, SUITE } from '../crypto/suite'
import { b64u, bytesOf, fromB64u } from '../p2p/canonical'
import { inflateBounded, readArchive, type ArchiveLimits } from '../packages/archive'
import { askHost, type HostChoice } from '../packages/decision'
import { checkFiles } from '../packages/signature'
import { readDocument } from '../packages/value'
import { packageVersion } from '../packages/version'
import { conflict, invalidLine, Refused } from '../refusal'
import { arr, choice, exactObject, int, lit, obj, record, str } from '../schema'
import { digestHex, validSha256 } from '../sha256'
import type { PreviewSource } from './preview'
import { previewDocument } from './preview_definition'
import { VIEW_LIMITS } from './ui/catalog'

const prefix = 'rchat-app:1:'
const shareLimit = 16 * 1024
const templateLimit = 20 * 1024 * 1024
const archive: ArchiveLimits = {
  entries: 3,
  packed: templateLimit,
  unpacked: templateLimit,
  maxFile: path => {
    switch (path) {
      case 'app.json':
        return VIEW_LIMITS.chars
      case 'manifest.json':
        return 16 * 1024
      case 'SIGNATURE':
        return 8 * 1024
      default:
        return null
    }
  },
}
const none = arr(str(), { max: 0 })
const manifest = exactObject(
  obj({
    format: lit(1),
    kind: lit('template'),
    app: str(),
    version: str(),
    created: int({ min: 0 }),
    files: record(str().refine(validSha256, 'a file hash'), { max: 1 }),
    from: exactObject(
      obj({
        engine: str({ min: 1, max: 64 }),
        place: choice('instance', 'p2p'),
      })
    ).optional(),
    needs: none.optional(),
  })
)
const name = str({ min: 1, max: 80 }).refine(
  value =>
    value.trim() === value &&
    [...value].length <= 40 &&
    !/[\p{Cc}\p{Cf}\p{Co}\p{Cn}\p{Default_Ignorable_Code_Point}\u2800]/u.test(value),
  'a visible name'
)
const header = obj({
  id: str().refine(id => /^[a-z][a-z0-9-]{1,39}$/.test(id), 'an app ID'),
  version: str({ max: 64 }).refine(
    v => !v.includes('+') && packageVersion(v)?.pre.length === 0,
    'a release version'
  ),
  name,
  author: obj({ name, key: str({ max: 4096 }).optional() }),
  collections: none.optional(),
  queries: none.optional(),
  settings: none.optional(),
  links: none.optional(),
  roles: none.optional(),
  privileges: none.optional(),
  migrations: none.optional(),
  signals: none.optional(),
})

type Input = Blob | string
export interface TemplateQuestion extends HostChoice {
  readonly app: string
  readonly version: string
  readonly name: string
  readonly author: string
  readonly fingerprint: string | null
  readonly known: boolean
  readonly aliases: readonly string[]
}

export interface TemplateHost {
  // Bound to one place and account. The first pin is an atomic insert, never a replacement.
  current(): boolean
  namesAllowed(app: string, author: string): boolean
  pinned(app: string): string | null
  pin(app: string, key: string): boolean
  blocked(key: string): boolean
  present(question: TemplateQuestion): void
}

const invalid = (line: string): never => {
  throw new Refused(invalidLine('template', line))
}
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })
const decode = (data: Uint8Array) => {
  try {
    return decoder.decode(data)
  } catch {
    return invalid('Choose a UTF-8 template.')
  }
}

async function unpack(input: Input) {
  const readPackage = async (bytes: Uint8Array) => {
    const files = await readArchive(bytes, archive)
    if (!files.has('manifest.json')) return invalid('This package is missing its manifest.')
    return files
  }
  if (typeof input !== 'string') {
    if (input.size > templateLimit) return invalid('Choose a template up to 20 MiB.')
    return readPackage(new Uint8Array(await input.arrayBuffer()))
  }
  try {
    if (!input.startsWith(prefix) || input.length > prefix.length + Math.ceil((shareLimit * 4) / 3))
      throw new RangeError()
    const packed = fromB64u(input.slice(prefix.length))
    if (!packed.length || packed.length > shareLimit) throw new RangeError()
    const data = await inflateBounded(packed, VIEW_LIMITS.chars + 32 * 1024, 'deflate')
    if (data[0] === 0x50 && data[1] === 0x4b) return readPackage(data)
    return new Map([['app.json', data]])
  } catch {
    return invalid('Paste a complete app share string.')
  }
}

function definition(data: Uint8Array) {
  if (data.length > VIEW_LIMITS.chars) return invalid('This template is too large to preview.')
  const text = decode(data)
  const doc = readDocument(text, VIEW_LIMITS.chars)
  const parsed = header.parse(doc)
  if (!doc || !parsed.ok) return invalid('Choose a local template without records or services.')
  const preview = previewDocument(doc)
  const aliases = preview.actions.flatMap(a => (a.slash ? [a.slash] : []))
  return { text, ...parsed.value, aliases: Object.freeze(aliases) }
}

async function verifyAuthor(encoded: string, body: Uint8Array, signature: Uint8Array) {
  await ready()
  const suite = described().suites.find(info => info.id === SUITE.h1)
  const key = suite && bytesOf(encoded, 1 + suite.verifyingKey)
  if (
    !suite ||
    !key ||
    signature.length !== 1 + suite.signature ||
    signature[0] !== suite.id ||
    !keyOk(key) ||
    !verifyUnder(SUITE.h1, key, body, signature).ok
  )
    return invalid('The author signature could not be verified.')
  return digestHex(key)
}

async function inspect(input: Input) {
  const files = await unpack(input)
  const document = files.get('app.json')
  if (!document) return invalid('This template is missing its definition.')
  const app = definition(document)
  const body = files.get('manifest.json')
  const signature = files.get('SIGNATURE')
  if (body) {
    const parsed = manifest.parse(readDocument(decode(body), 16 * 1024))
    if (
      !parsed.ok ||
      parsed.value.app !== app.id ||
      parsed.value.version !== app.version ||
      !checkFiles(files, parsed.value.files, ['manifest.json', 'SIGNATURE'])
    )
      return invalid('The template differs from its file list.')
  }
  const key = app.author.key
  if (Boolean(signature) !== (key !== undefined))
    return invalid('The author key and signature must appear together.')
  const fingerprint = signature && key && body ? await verifyAuthor(key, body, signature) : null
  if (signature && !fingerprint) return invalid('The author signature is missing its key.')
  return { ...app, fingerprint }
}

// Nothing authored is decoded until the ordinary viewing gate admits this visit.
// Every opening is reviewed independently and does not register a saved alias.
export function templateSource(input: Input, host: TemplateHost): PreviewSource {
  return Object.freeze({
    installation: crypto.randomUUID(),
    publisher: 'local-template',
    revision: 'selected',
    name: 'App template',
    async read(signal?: AbortSignal) {
      if (!signal || signal.aborted || !host.current()) return null
      const { text, id, name, version, author, fingerprint, aliases } = await inspect(input)
      const valid = () => !signal.aborted && host.current()
      if (!valid()) return null
      const { key } = author
      const previous = host.pinned(id)
      const allowed = () => {
        if (!host.namesAllowed(name, author.name))
          return invalid('Choose a different app or author name.')
        if (
          (key && host.blocked(key)) ||
          (previous && previous !== key) ||
          host.pinned(id) !== previous
        )
          throw new Refused(conflict('The author key is blocked or has changed.'))
      }
      allowed()
      if (
        !(await askHost(
          q => host.present(q),
          {
            app: id,
            name,
            version,
            author: author.name,
            fingerprint,
            known: previous !== null,
            aliases,
          },
          signal
        )) ||
        !valid()
      )
        return null
      allowed()
      if (key && previous === null && (!host.pin(id, key) || host.pinned(id) !== key))
        return invalid('This device could not remember the author key.')
      return valid() ? text : null
    },
  })
}

// Only the definition is shared. No draft input, grants or account metadata.
export async function sharePreview(text: string): Promise<string> {
  if (text.length > VIEW_LIMITS.chars) return invalid('This template is too large to share.')
  const bytes = new TextEncoder().encode(text)
  if (definition(bytes).author.key !== undefined)
    return invalid('Share the signed package to keep its signature.')
  const stream = new Blob([bytes]).stream().pipeThrough(new CompressionStream('deflate'))
  const result = await readStart(stream, shareLimit)
  if (result.cut) return invalid('Share this template as a file instead.')
  return prefix + b64u(result.bytes)
}
