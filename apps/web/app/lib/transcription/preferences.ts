import { transcriptionEndpoint } from '../api/transcription'
import type { AccountSession } from '../client/session'
import { cell } from '../place/live'
import { bool, choice, obj, str, type Infer } from '../schema'
import { Secret } from '../secret'
import { defineSetting, versioned } from '../settings'
import { LOCAL_MODELS } from './local_models'

export { transcriptionEndpoint }

// The language codes supported by both multilingual Whisper models.
export const spokenLanguages =
  'af am ar as az ba be bg bn bo br bs ca cs cy da de el en es et eu fa fi fo fr gl gu ha haw he hi hr ht hu hy id is it ja jw ka kk km kn ko la lb ln lo lt lv mg mi mk ml mn mr ms mt my ne nl nn no oc pa pl ps pt ro ru sa sd si sk sl sn so sq sr su sv sw ta te tg th tk tl tr tt uk ur uz vi yi yo zh'.split(
    ' '
  )

const fields = obj({
  provider: choice('local', 'remote'),
  model: str().refine(id => LOCAL_MODELS.some(m => m.id === id), 'a Whisper model'),
  automatic: bool,
  language: str().refine(s => !s || spokenLanguages.includes(s), 'a language code'),
  endpoint: str().refine(s => !s || transcriptionEndpoint(s) === s, 'a transcription URL'),
  endpointModel: str({ min: 1, max: 128 }).refine(
    s => s === s.trim() && !/\p{C}/u.test(s),
    'a model name'
  ),
})
type Preferences = Infer<typeof fields>

const defaults: Preferences = {
  provider: 'local',
  model: LOCAL_MODELS[0].id,
  automatic: false,
  language: '',
  endpoint: '',
  endpointModel: 'whisper-1',
}

// Only the account's choices on this device. Neither the API key nor the
// results are part of the setting or the account profile.
const setting = defineSetting({
  scope: 'account',
  key: (origin: string, user: string) => 'rchat_transcription:' + JSON.stringify([origin, user]),
  ...versioned(
    1,
    fields,
    ({ provider, model, automatic, language, endpoint, endpointModel }) => ({
      provider,
      model,
      automatic,
      language,
      endpoint,
      endpointModel,
    }),
    defaults
  ),
})

export interface Plan {
  readonly prefs: Readonly<Preferences>
  readonly key: Secret | null
  readonly signal: AbortSignal
  readonly saved: boolean
}

// Every in-flight request is bound to the settings the person saw. A change
// invalidates that consent immediately, including any queued call audio.
function createOptions(account: AccountSession, session: AbortSignal, user: string | null) {
  const { conn } = account
  const origin = conn.origin
  let version = new AbortController()
  const state = cell<Plan>({
    prefs: Object.freeze(user ? setting.read(conn, origin, user) : defaults),
    key: null,
    signal: version.signal,
    saved: true,
  })
  const dispose = () => {
    session.removeEventListener('abort', dispose)
    version.abort()
    state.set({ prefs: defaults, key: null, signal: version.signal, saved: true })
  }
  session.addEventListener('abort', dispose, { once: true })

  function save(patch: Partial<Preferences>, newKey?: string) {
    if (
      version.signal.aborted ||
      conn.origin !== origin ||
      account.store.getState().me?.username !== (user ?? undefined)
    )
      return false
    const current = state.get()
    const parsed = fields.parse({ ...current.prefs, ...patch })
    if (!parsed.ok) return false
    const prefs = parsed.value
    if (prefs.provider !== 'local' || prefs.model !== current.prefs.model) prefs.automatic = false
    let key = prefs.endpoint === current.prefs.endpoint ? current.key : null
    if (newKey !== undefined) key = Secret.from(newKey.trim())
    if (!prefs.endpoint || prefs.provider !== 'remote') key = null
    const saved = !user || setting.write(conn, prefs, origin, user)
    version.abort()
    version = new AbortController()
    state.set({ prefs: Object.freeze(prefs), key, signal: version.signal, saved })
    return true
  }
  return { state, save, dispose, origin, user, approvedModel: '' }
}

export type Options = ReturnType<typeof createOptions>
const sessions = new WeakMap<AbortSignal, Options>()

export function transcriptionOptions(account: AccountSession) {
  const session = account.lifetime.sessionMark()
  const user = account.store.getState().me?.username ?? null
  let options = sessions.get(session)
  if (!options || options.origin !== account.conn.origin || options.user !== user) {
    options?.dispose()
    options = createOptions(account, session, user)
    sessions.set(session, options)
  }
  return options
}
