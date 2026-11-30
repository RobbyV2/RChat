// The desktop receives only the shortcuts configured for the current call. The shell returns
// indices in that registration. It never sends a system key, button or typed character.
import { arr, bool, choice, int, obj, tagged, type Infer } from '../schema'
import type { MicGate } from '../mic_gate'
import {
  actionsFor,
  isHold,
  sameBind,
  typingKey,
  type Bind,
  type VoiceAction,
  type VoiceInput,
} from '../voice_input'
import type { VoiceAct } from '../voice_keys'
import { invoke } from './desktop'

const availability = choice('ready', 'portal', 'focused', 'permission', 'setup')
type Availability = Infer<typeof availability>
const message = tagged('kind', {
  status: obj({ state: availability }),
  bind: obj({ index: int({ min: 0, max: 23 }), down: bool }),
  portal: obj({ indices: arr(int({ min: 0, max: 23 }), { max: 24 }) }),
  release: obj({}),
})

export const shortcutMouse = (button: number) => button === 1 || button === 3 || button === 4

interface Shortcut {
  action: VoiceAction
  bind: Bind
}

interface Driver {
  check(direct: boolean, request: boolean): Promise<unknown>
  listen(
    serial: number,
    shortcuts: Shortcut[],
    direct: boolean,
    setup: boolean,
    event: (value: unknown) => void
  ): Promise<void>
  renew(serial: number): Promise<boolean>
  stop(serial: number): Promise<void>
}

// One promise per loaded document. Commands queued by a document that has since navigated
// carry its old page number, even if they reach the shell after the new call has started.
let page: Promise<number> | undefined
const currentPage = () =>
  (page ??= invoke<number>('voice_shortcut_page').catch(error => {
    page = undefined
    throw error
  }))

const desktop: Driver = {
  check: (direct, request) => invoke('voice_shortcut_status', { direct, request }),
  listen: async (serial, shortcuts, direct, setup, event) => {
    const { Channel } = await import('@tauri-apps/api/core')
    await invoke('voice_shortcuts', {
      registration: { page: await currentPage(), serial, shortcuts, direct, setup },
      events: new Channel(event),
    })
  },
  renew: async serial => invoke('renew_voice_shortcuts', { page: await currentPage(), serial }),
  stop: async serial => invoke('stop_voice_shortcuts', { page: await currentPage(), serial }),
}

interface Call {
  gate: MicGate
  act: () => VoiceAct
  current: () => boolean
  focused: () => boolean
  typing: () => boolean
}

export class DesktopVoiceShortcuts {
  private serial = 0
  private probe = 0
  private state: Availability | null = null
  private listeners = new Set<() => void>()
  private granted = new Set<number>()
  private call: { setup: (show: boolean) => void; stop: () => void; shortcuts: Shortcut[] } | null =
    null

  constructor(private readonly driver: Driver) {}

  inCall = () => this.call !== null
  status = () => this.state
  subscribe = (listener: () => void) => {
    this.listeners.add(listener)
    return () => void this.listeners.delete(listener)
  }

  private report(state: Availability | null) {
    if (this.state === state) return
    this.state = state
    for (const listener of this.listeners) listener()
  }

  async check(direct: boolean, request = false) {
    const probe = ++this.probe
    const value = availability.parse(await this.driver.check(direct, request).catch(() => null))
    if (probe !== this.probe) return
    const state = value.ok ? value.value : 'focused'
    if (this.call) {
      // macOS grants permission in System Settings. Retry the call's tap when focus returns.
      if (state === 'ready' && (this.state === 'permission' || this.state === 'focused'))
        this.call.setup(false)
    } else this.report(state)
  }

  async renew() {
    const serial = this.serial
    const call = this.call
    if (!call || (await this.driver.renew(serial).catch(() => false))) return
    if (
      this.serial === serial &&
      (this.state === null || this.state === 'ready' || this.state === 'portal')
    )
      call.setup(false)
  }

  setUp() {
    this.call?.setup(true)
  }

  // The compositor reserves its granted shortcuts. For those only, it also owns the focused press.
  portalOwns(bind: Bind) {
    return (
      this.state === 'portal' &&
      !!this.call?.shortcuts.some((s, index) => this.granted.has(index) && sameBind(s.bind, bind))
    )
  }

  join(input: VoiceInput, call: Call) {
    if (!call.current()) return () => {}
    this.call?.stop()
    const shortcuts = actionsFor(input.mode).flatMap(action =>
      input.binds[action]
        .filter(b => b.kind === 'key' || (b.kind === 'mouse' && shortcutMouse(b.button)))
        .map(bind => ({ action, bind }))
    )
    if (shortcuts.length === 0) return () => {}
    const { gate } = call
    let serial = 0
    const held = new Set<number>()
    const release = () => {
      held.clear()
      gate.releaseAll()
    }
    const start = (show: boolean) => {
      if (!call.current()) return
      release()
      const run = ++this.serial
      serial = run
      this.report(null)
      const receive = (raw: unknown) => {
        if (
          serial !== run ||
          this.serial !== run ||
          !call.current() ||
          gate.settings() !== input ||
          gate.recordingKeys()
        )
          return
        const parsed = message.parse(raw)
        if (!parsed.ok) return
        const event = parsed.value
        if (event.kind === 'release') return release()
        if (event.kind === 'portal') {
          this.granted = new Set(event.indices)
          this.report(event.indices.length ? 'portal' : 'setup')
          return
        }
        if (event.kind === 'status') {
          this.report(event.state)
          return
        }
        const bound = shortcuts[event.index]
        if (!bound) return
        const { action, bind } = bound
        const source = `native-${event.index}`
        if (!event.down) {
          if (held.delete(event.index) && isHold(action)) gate.release(action, source)
          return
        }
        if (held.has(event.index)) return
        // A regular desktop hook observes the same physical stroke as the foreground page.
        // The portal consumes its shortcut itself, even when RChat has focus.
        if (call.focused() && (!this.portalOwns(bind) || (call.typing() && typingKey(bind)))) return
        const act = call.act()
        if (!act) return
        held.add(event.index)
        if (isHold(action)) gate.press(action, source)
        else act(action)
      }
      void this.driver.listen(run, shortcuts, input.direct, show, receive).catch(() => {
        if (this.serial !== run) return
        release()
        this.report('focused')
      })
    }
    const stop = () => {
      if (!serial || this.serial !== serial) return
      release()
      this.call = null
      this.probe++
      this.report(null)
      void this.driver.stop(++this.serial).catch(() => {})
    }
    this.call = { setup: start, stop, shortcuts }
    start(false)
    return stop
  }
}

export const desktopVoice = new DesktopVoiceShortcuts(desktop)
