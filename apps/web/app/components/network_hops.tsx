'use client'

import { Trash2 } from 'lucide-react'
import { newHop, type ProxyHop, type ProxyProtocol } from '../lib/platform/network'
import { Button, IconButton, Select, TextField } from './controls'
import { Grid, Row, Stack } from './layout'
import { SettingNotes, SettingSwitch } from './settings_fields'

const METHODS = [
  '2022-blake3-aes-256-gcm',
  '2022-blake3-aes-128-gcm',
  '2022-blake3-chacha20-poly1305',
  'aes-256-gcm',
  'chacha20-ietf-poly1305',
]
const TYPES = {
  socks5: 'SOCKS5',
  http: 'HTTP CONNECT',
  https: 'HTTPS',
  socks4a: 'SOCKS4a',
  shadowsocks: 'Shadowsocks',
  tor: 'Tor',
  i2p: 'I2P',
}
type Choice = keyof typeof TYPES
const available = (other?: ProxyProtocol): Choice[] =>
  other === 'socks5'
    ? ['http', 'https']
    : other === 'http'
      ? ['socks5']
      : ['socks5', 'http', 'https', 'socks4a', 'shadowsocks']

function changeType(hop: ProxyHop, choice: Choice): ProxyHop {
  const base = { id: hop.id, host: hop.host, port: hop.port }
  if (choice === 'http' || choice === 'https')
    return { ...base, kind: 'http', tls: choice === 'https', user: hop.user }
  if (choice === 'socks5') return { ...base, kind: choice, remoteDns: true, user: hop.user }
  if (choice === 'shadowsocks') return { ...base, kind: choice, method: METHODS[0] }
  return { ...base, kind: choice }
}

export function ProxyChain({
  chain,
  update,
  password,
  onSecret,
}: {
  chain: ProxyHop[]
  update: (chain: ProxyHop[]) => void
  password: (id: string, field: HTMLInputElement | null) => void
  onSecret: () => void
}) {
  const first = chain[0]?.kind
  const addSecond = first === 'http' || first === 'socks5'
  return (
    <Stack gap="md">
      {chain.map((hop, i) => {
        const edit = (next: ProxyHop) => update(chain.map(h => (h === hop ? next : h)))
        const type = hop.kind === 'http' && hop.tls ? 'https' : hop.kind
        const engine = type === 'tor' || type === 'i2p'
        const key = type === 'shadowsocks'
        const choices = available(chain[1 - i]?.kind)
        return (
          <Stack
            key={hop.id}
            gap="none"
            look="@container"
            role="group"
            aria-label={i === 0 ? 'First proxy' : 'Second proxy'}
          >
            <SettingNotes gap="md">
              <Row gap="md" justify="between">
                <span className="text-sm font-medium">
                  {i === 0 ? 'First proxy' : 'Second proxy'}
                </span>
                <IconButton
                  icon={Trash2}
                  label={i === 0 ? 'Remove first proxy' : 'Remove second proxy'}
                  onClick={() => update(chain.filter(h => h !== hop))}
                />
              </Row>
              {engine ? (
                <p className="text-sm">{TYPES[type]} needs a newer version of the app.</p>
              ) : (
                <>
                  <Select
                    label="Proxy type"
                    value={type}
                    onChange={e => edit(changeType(hop, e.target.value as Choice))}
                  >
                    {choices.map(t => (
                      <option key={t} value={t}>
                        {TYPES[t]}
                      </option>
                    ))}
                  </Select>
                  <Grid
                    gap="md"
                    cols={1}
                    align="start"
                    look={key ? '@2xl:grid-cols-2' : '@md:grid-cols-2'}
                  >
                    <TextField
                      label="Host"
                      autoComplete="off"
                      autoCapitalize="none"
                      spellCheck={false}
                      value={hop.host ?? ''}
                      onChange={e => edit({ ...hop, host: e.target.value.trim() })}
                    />
                    <TextField
                      label="Port"
                      type="number"
                      inputMode="numeric"
                      min={1}
                      max={65535}
                      value={hop.port ?? ''}
                      onChange={e =>
                        edit({ ...hop, port: e.target.value ? Number(e.target.value) : null })
                      }
                    />
                    {key ? (
                      <Select
                        label="Cipher"
                        value={hop.method ?? METHODS[0]}
                        onChange={e => edit({ ...hop, method: e.target.value })}
                      >
                        {METHODS.map(method => (
                          <option key={method} value={method}>
                            {method}
                          </option>
                        ))}
                      </Select>
                    ) : (
                      <TextField
                        label="User name (optional)"
                        autoComplete="off"
                        autoCapitalize="none"
                        spellCheck={false}
                        value={hop.user ?? ''}
                        onChange={e => edit({ ...hop, user: e.target.value || null })}
                      />
                    )}
                    {(key || (type !== 'socks4a' && !!hop.user)) && (
                      <Stack gap="xs">
                        <TextField
                          key={type}
                          ref={field => password(hop.id, field)}
                          type="password"
                          autoComplete="new-password"
                          label={key ? 'Key' : 'Password'}
                          onChange={onSecret}
                        />
                        <p className="text-xs text-on-surface-variant">
                          Kept in this device's keychain. Never synced or exported. Leave blank to
                          keep a saved value.
                        </p>
                      </Stack>
                    )}
                  </Grid>
                </>
              )}
            </SettingNotes>
            {type === 'socks5' && (
              <SettingSwitch
                label="Resolve names at the proxy"
                value={hop.remoteDns ?? true}
                onChange={remoteDns => edit({ ...hop, remoteDns })}
                hint={
                  hop.remoteDns === false
                    ? 'Name lookups leave this device directly. Your network can see which instances you use.'
                    : undefined
                }
              />
            )}
          </Stack>
        )
      })}
      <SettingNotes>
        {chain.length === 2 ? (
          <p className="text-sm text-on-surface-variant">
            Traffic goes through the first proxy, then the second.
          </p>
        ) : chain.length === 0 ? (
          <Button place="self-start" onClick={() => update([newHop()])}>
            Add a proxy
          </Button>
        ) : (
          addSecond && (
            <Button
              place="self-start"
              onClick={() => update([...chain, newHop(first === 'http' ? 'socks5' : 'http')])}
            >
              Add a second proxy
            </Button>
          )
        )}
      </SettingNotes>
    </Stack>
  )
}
