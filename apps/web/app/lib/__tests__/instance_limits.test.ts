import { describe, expect, test } from 'bun:test'
import { reconnectDelay } from '../backoff'
import { DEFAULT_LIMITS, limitsOf, tooLargeText, voiceUserLimitMax } from '../instance_limits'
import { InstanceConnection } from '../instances'
import { startMode, useStore } from '../store'
import type { InstanceInfo, SiteSettings } from '../types'

const MIB = 1024 * 1024

const info: InstanceInfo = {
  software: 'rchat',
  id: 'abc123',
  name: 'Lobby',
  host: 'chat.example.com',
  version: '0.4.0',
  api_version: '1.1',
  public_url: 'https://chat.example.com',
  api_url: 'https://chat.example.com/api',
  ws_url: 'wss://chat.example.com/api/ws',
  peerjs_url: 'https://chat.example.com:9001/peerjs',
  instance_url: 'https://chat.example.com/api/instance',
  jwks_uri: 'https://chat.example.com/.well-known/jwks.json',
  features: { guests: true, uploads: true, previews: true, identity_assertions: true },
  limits: {
    message_chars: 4000,
    name_chars: 100,
    upload_bytes: 25 * MIB,
    media_retention_secs: 86400,
    page_size: 50,
    assertion_ttl_secs: 300,
  },
}

describe('instance limits', () => {
  test('the defaults are the values before servers sent them', () => {
    expect(DEFAULT_LIMITS).toEqual({
      message_chars: 4000,
      upload_bytes: 25 * MIB,
      avatar_upload_bytes: 8 * MIB,
      voice_room_max: 25,
      follows_per_channel: 50,
      reconnect_base_ms: 1000,
      reconnect_cap_ms: 30000,
      reconnect_floor_ms: 250,
      resync_jitter_ms: 10000,
      catch_up_delay_ms: 5000,
      servers_per_account: 0,
      scheduled_per_account: 0,
      session_max_age_secs: 0,
      session_idle_secs: 0,
      media_retention_secs: 86400,
      e2ee: {
        max_group_leaves: 5000,
        guests_per_group: 500,
        key_retention_days: 30,
        devices_per_account: 20,
        keypackages_per_device: 32,
        keypackage_days: 56,
        backup_max_mib: 64,
        small_group_leaves: 50,
        catchup_max_mib: 64,
        rotations_per_day: 1,
        message_chars: 4000,
      },
      screen_share: { height: 1440, fps: 60, kbps: 12_000 },
    })
  })

  test('the screen share caps a server sends are taken, missing and bad ones default', () => {
    expect(limitsOf(info).screen_share).toBe(DEFAULT_LIMITS.screen_share)
    const sent = (screen_share: unknown) =>
      limitsOf({ ...info, limits: { ...info.limits, screen_share } } as unknown as InstanceInfo)
        .screen_share
    expect(sent({ max_height: 2160, max_fps: 120, max_kbps: 50_000 })).toEqual({
      height: 2160,
      fps: 120,
      kbps: 50_000,
    })
    expect(sent({ max_height: 720 })).toEqual({ height: 720, fps: 60, kbps: 12_000 })
    expect(sent({ max_height: 0, max_fps: -5, max_kbps: 'x' })).toBe(DEFAULT_LIMITS.screen_share)
    for (const bad of [null, 'x', 7, []]) expect(sent(bad)).toBe(DEFAULT_LIMITS.screen_share)
  })

  test('older servers give the default e2ee limits', () => {
    expect(limitsOf(info).e2ee).toEqual(DEFAULT_LIMITS.e2ee)
    const short = { ...info, limits: { ...info.limits, message_chars: 500 } }
    expect(limitsOf(short).e2ee).toEqual({ ...DEFAULT_LIMITS.e2ee, message_chars: 500 })
    const long = { ...info, limits: { ...info.limits, message_chars: 20_000 } }
    expect(limitsOf(long).e2ee.message_chars).toBe(12_288)
    const sent = {
      ...info,
      limits: {
        ...info.limits,
        e2ee: { guests_per_group: 0, backup_max_mib: 0, keypackage_days: -1, message_chars: 'x' },
      },
    } as unknown as InstanceInfo
    expect(limitsOf(sent).e2ee).toEqual({
      ...DEFAULT_LIMITS.e2ee,
      guests_per_group: 0,
      backup_max_mib: 0,
    })
    for (const e2ee of [null, 'x', 7, []])
      expect(
        limitsOf({ ...info, limits: { ...info.limits, e2ee } } as unknown as InstanceInfo).e2ee
      ).toEqual(DEFAULT_LIMITS.e2ee)
  })

  test('older servers and bad values give the defaults', () => {
    expect(limitsOf(null)).toEqual(DEFAULT_LIMITS)
    const bad = {
      ...info,
      limits: { message_chars: -5, upload_bytes: Number.NaN },
    } as unknown as InstanceInfo
    expect(limitsOf(bad).message_chars).toBe(4000)
    expect(limitsOf(bad).upload_bytes).toBe(25 * MIB)
    expect(
      limitsOf({ ...info, limits: { ...info.limits, message_chars: 500 } }).message_chars
    ).toBe(500)
    for (const limits of [undefined, null, 'x', { upload_bytes: '9' }, { message_chars: Infinity }])
      expect(limitsOf({ ...info, limits } as unknown as InstanceInfo)).toEqual(DEFAULT_LIMITS)
  })

  test('limits a newer server adds are read, missing ones default', () => {
    const newer = {
      ...info,
      limits: { ...info.limits, upload_bytes: MIB, servers_per_account: 1000, extra: 7 },
    } as unknown as InstanceInfo
    expect(limitsOf(newer)).toEqual({
      ...DEFAULT_LIMITS,
      message_chars: 4000,
      upload_bytes: MIB,
      servers_per_account: 1000,
    })
  })

  test('reconnect timings come from the instance', () => {
    const timed = {
      ...info,
      limits: {
        ...info.limits,
        reconnect_base_ms: 2000,
        reconnect_cap_ms: 5000,
        reconnect_floor_ms: 400,
        resync_jitter_ms: 0,
        catch_up_delay_ms: 100,
      },
    }
    const limits = limitsOf(timed)
    expect([limits.resync_jitter_ms, limits.catch_up_delay_ms]).toEqual([0, 100])
    const top = () => 0.999999
    expect(reconnectDelay(0, limits, top)).toBe(1999)
    expect(reconnectDelay(1, limits, top)).toBe(3999)
    expect(reconnectDelay(5, limits, top)).toBe(4999)
    expect(reconnectDelay(3, limits, () => 0)).toBe(400)
    expect(reconnectDelay(0, limitsOf(null), top)).toBe(999)
    expect(reconnectDelay(0, limitsOf(null), () => 0)).toBe(250)
    const ends = {
      origin: 'https://chat.example.com',
      api: 'https://chat.example.com',
      url: () => 'wss://chat.example.com/api/ws',
      probe: () => 'https://chat.example.com/api/health',
      peer: () => null,
    }
    const conn = new InstanceConnection(
      ends as unknown as ConstructorParameters<typeof InstanceConnection>[0],
      timed
    )
    const pinned = (conn as unknown as { pinned: { timings: () => unknown } }).pinned
    expect(pinned.timings()).toEqual(limits)
    conn.info = null
    expect(pinned.timings()).toEqual(DEFAULT_LIMITS)
  })

  test('the same info gives the same limits object', () => {
    const x = { ...info, limits: { ...info.limits, message_chars: 9 } }
    expect(limitsOf(x)).toBe(limitsOf(x))
  })

  test('voice channel settings follow the advertised room size, including unlimited sites and older servers', () => {
    const size = (n: number) => ({ ...info, limits: { ...info.limits, voice_room_max: n } })
    expect(voiceUserLimitMax(info)).toBe(25)
    expect(voiceUserLimitMax(size(7))).toBe(7)
    expect(limitsOf(size(0)).voice_room_max).toBe(0)
    expect(voiceUserLimitMax(size(0))).toBe(10_000)
  })

  test('the upload error names the configured size', () => {
    expect(tooLargeText(25 * MIB)).toBe('File exceeds 25MB limit')
    expect(tooLargeText(MIB)).toBe('File exceeds 1MB limit')
  })

  test('picking a file follows the instance upload size', () => {
    const settings = {
      ...useStore.getState().settings,
      asset_uploads: true,
      p2p_attachments: false,
    } as SiteSettings
    expect(startMode(settings, 2 * MIB, MIB)).toBe('server')
    expect(startMode({ ...settings, p2p_attachments: true }, 2 * MIB, MIB)).toBe('p2p')
    expect(startMode({ ...settings, p2p_attachments: true }, MIB, MIB)).toBe('server')
    const file = (size: number) =>
      ({ name: 'f.bin', size, type: '', slice: () => new Blob([]) }) as unknown as File
    useStore.setState({
      settings,
      instance: { ...info, limits: { ...info.limits, upload_bytes: MIB } },
      pending: {},
      error: null,
    })
    useStore.getState().uploadFile('c1', file(2 * MIB))
    expect(useStore.getState().pending.c1).toBeUndefined()
    expect(useStore.getState().error).toBe('File exceeds 1MB limit')
    useStore.setState({ instance: null, error: null })
    useStore.getState().uploadFile('c1', file(2 * MIB))
    expect(useStore.getState().pending.c1?.mode).toBe('server')
    useStore.setState({ pending: {}, error: null })
  })
})
