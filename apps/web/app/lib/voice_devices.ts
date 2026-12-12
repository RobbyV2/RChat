import { createStore, type StoreApi } from 'zustand/vanilla'
import type { Cancel } from './clock'
import { DEVICE_ID_MAX, deviceSurvey, type DeviceSurvey } from './device_list'
import { obj, str } from './schema'
import { defineSetting, versioned, type SettingPlace } from './settings'

export type DeviceKind = MediaDeviceKind
export type InputKind = Exclude<DeviceKind, 'audiooutput'>

type Choices = Record<DeviceKind, string>
const DEFAULTS: Choices = { audioinput: '', audiooutput: '', videoinput: '' }
const id = str({ max: DEVICE_ID_MAX }).refine(s => s !== 'default', 'a device id or empty')
const codec = versioned(
  1,
  obj({ audioinput: id, audiooutput: id, videoinput: id }),
  value => ({ ...value }),
  DEFAULTS
)

const setting = defineSetting({
  scope: 'account',
  key: (origin: string, user: string) => 'rchat_call_devices:' + JSON.stringify([origin, user]),
  ...codec,
})

export const deviceTitle = {
  audioinput: 'Microphone',
  audiooutput: 'Speakers',
  videoinput: 'Camera',
} as const

interface DeviceState {
  selected: Choices
  pending: Partial<Choices>
  errors: Partial<Choices>
  unsaved: boolean
  output: { id: string; missing: boolean }
}

export interface ActiveInputs {
  change(kind: InputKind, id: string, signal: AbortSignal): Promise<boolean>
}

const UNAVAILABLE_OUTPUT = 'Audio paused. Reconnect your speakers or choose another output.'

// Each session owns the devices of its current account. Guests have a temporary choice.
// A live capture must accept a switch before it is saved.
export class VoiceDevices {
  readonly state: StoreApi<DeviceState>
  private active = new Set<ActiveInputs>()
  private requests = new Map<DeviceKind, AbortController>()
  private readonly save: (next: Choices) => boolean
  private watching: Cancel | null = null
  private players = 0
  private retry = new Map<DeviceKind, string>()
  private listedOutput = false

  constructor(
    owner: { conn: SettingPlace & { origin: string }; user: string } | null,
    readonly survey: DeviceSurvey = deviceSurvey
  ) {
    const origin = owner?.conn.origin ?? ''
    const selected = owner ? setting.read(owner.conn, origin, owner.user) : DEFAULTS
    this.save = owner
      ? next => owner.conn.origin === origin && setting.write(owner.conn, next, origin, owner.user)
      : () => true
    this.state = createStore<DeviceState>(() => ({
      selected,
      errors: {},
      pending: {},
      unsaved: false,
      output: { id: selected.audiooutput, missing: false },
    }))
  }

  current = (kind: DeviceKind) => this.state.getState().selected[kind]

  private inspect = () => {
    const { status, found } = this.survey.get()
    const { output } = this.state.getState()
    if (status !== 'ready' || !output.id) return
    const present = found.some(d => d.kind === 'audiooutput' && d.deviceId === output.id)
    if (present) this.listedOutput = true
    if (!this.listedOutput || output.missing === !present) return
    this.state.setState({ output: { ...output, missing: !present } })
    this.problem('audiooutput', present ? undefined : UNAVAILABLE_OUTPUT)
  }

  private observe() {
    if (this.active.size || this.players) {
      if (!this.watching) {
        this.watching = this.survey.subscribe(this.inspect)
        this.inspect()
      }
      return
    }
    this.watching?.()
    this.watching = null
    this.listedOutput = false
    this.problem('audiooutput', undefined)
    this.state.setState({ output: { id: this.current('audiooutput'), missing: false } })
  }

  attach(inputs: ActiveInputs): Cancel {
    this.active.add(inputs)
    this.observe()
    return () => {
      if (!this.active.delete(inputs)) return
      for (const kind of ['audioinput', 'videoinput'] as const) {
        this.cancel(kind)
        this.problem(kind, undefined)
      }
      this.observe()
    }
  }

  retryChoice(kind: DeviceKind) {
    return this.retry.get(kind) ?? this.current(kind)
  }

  problem(kind: DeviceKind, message: string | undefined) {
    if (!message) this.retry.delete(kind)
    if (this.state.getState().errors[kind] === message) return
    this.state.setState(s => ({ errors: { ...s.errors, [kind]: message } }))
  }

  private cancel(kind: DeviceKind) {
    const previous = this.requests.get(kind)
    if (!previous) return
    previous.abort()
    this.requests.delete(kind)
    this.state.setState(s => ({ pending: { ...s.pending, [kind]: undefined } }))
  }

  async choose(kind: DeviceKind, value: string) {
    const choice = value === 'default' ? '' : value
    if (!id.parse(choice).ok) return false
    this.survey.refresh()
    this.cancel(kind)
    this.retry.delete(kind)
    const request = new AbortController()
    this.requests.set(kind, request)
    this.state.setState(s => ({
      pending: { ...s.pending, [kind]: choice },
      errors: { ...s.errors, [kind]: undefined },
    }))
    try {
      if (kind === 'audiooutput') {
        await this.survey.verifyOutput(choice, request.signal)
      } else {
        for (const inputs of this.active) {
          if (!(await inputs.change(kind, choice, request.signal)) || request.signal.aborted)
            return false
        }
      }
      if (request.signal.aborted) return false
      const selected = { ...this.state.getState().selected, [kind]: choice }
      if (kind === 'audiooutput') this.listedOutput = false
      this.state.setState({
        selected,
        unsaved: !this.save(selected),
        ...(kind === 'audiooutput' ? { output: { id: choice, missing: false } } : {}),
      })
      if (kind === 'audiooutput') this.inspect()
      return true
    } catch {
      if (!request.signal.aborted) {
        this.retry.set(kind, choice)
        this.problem(
          kind,
          kind === 'audiooutput'
            ? 'Couldn’t switch speakers. Check sound settings or choose another output.'
            : `Couldn’t switch. Check ${deviceTitle[kind].toLowerCase()} access or choose another device.`
        )
      }
      return false
    } finally {
      if (this.requests.get(kind) === request) {
        this.requests.delete(kind)
        this.state.setState(s => ({ pending: { ...s.pending, [kind]: undefined } }))
        this.survey.refresh()
      }
    }
  }

  // No audio is attached until the player has the requested sink. Serialize sink changes on
  // the element, including across React effect cleanups that reuse it.
  connect(player: HTMLMediaElement, ready: (canPlay: boolean) => void): Cancel {
    let current = true
    this.players++
    this.observe()
    const set = (output: DeviceState['output']) => {
      const live = () => current && this.state.getState().output === output
      ready(false)
      if (output.missing) return
      const { hardware } = this.survey
      if (!output.id && !player.sinkId && !routing.has(player)) {
        ready(true)
        return
      }
      const previous = routing.get(player) ?? Promise.resolve()
      const applying = previous.then(async () => {
        if (!live()) return
        try {
          await hardware.route(player, output.id)
        } catch {
          if (live()) this.problem('audiooutput', UNAVAILABLE_OUTPUT)
          return
        }
        if (live()) ready(true)
      })
      routing.set(player, applying)
      void applying.finally(() => {
        if (routing.get(player) === applying) routing.delete(player)
      })
    }
    const off = this.state.subscribe((next, prev) => {
      if (next.output !== prev.output) set(next.output)
    })
    set(this.state.getState().output)
    return () => {
      if (!current) return
      current = false
      off()
      this.players--
      this.observe()
    }
  }
}

const routing = new WeakMap<HTMLMediaElement, Promise<void>>()
