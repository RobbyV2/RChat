import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { LastHour, PowEditor } from '../../components/admin/pow'
import { NetworkDetails } from '../../components/admin/network_check'
import { changedValues, classEditor, GROUPS, POW_ROWS, powSearch, workHint } from '../admin_pow'
import type { PowAdmin } from '../api/gen'
import { rowAnchor } from '../settings_page'

const saved: PowAdmin = {
  pinned: ['pow_k'],
  keys: [],
  policy_file: null,
  policy_rules: [],
  start: {
    ceiling: 67108864,
    slow_rate: 500000,
    key_days: 7,
    load_high: 12,
    exempt_loopback: false,
  },
  values: Object.fromEntries(
    POW_ROWS.map(row => [
      row.key,
      row.kind === 'number'
        ? String(row.min)
        : row.kind === 'choice'
          ? row.options[0].value
          : row.kind === 'switch'
            ? 'off'
            : '',
    ])
  ),
}

test('each proof of work setting has one searchable editor and pinned values are read only', () => {
  const html = renderToStaticMarkup(<PowEditor saved={saved} save={async () => {}} />)
  expect(GROUPS.flatMap(g => g.keys).sort()).toEqual(POW_ROWS.map(r => r.key).sort())
  for (const row of POW_ROWS) {
    expect(powSearch.some(r => r.id === row.key)).toBe(true)
    expect(html.split('id="' + rowAnchor(row.key) + '"')).toHaveLength(2)
  }
  expect(html).toContain('Set in the server config')
  expect(html).toContain('POW_K')
  expect(html.match(/type="range"/g)).toHaveLength(3)
  expect(
    changedValues(saved, {
      pow_k: '32',
      pow_signin: 'on',
      pow_who: saved.values.pow_who,
      other: '1',
    })
  ).toEqual({ pow_signin: 'on' })
  expect(workHint(2_000_000, 500_000)).toContain('about 4 seconds on a slow phone')
})

test('edits change only the selected action and keep partial overrides intact', () => {
  const rates = classEditor('{"read":{"guests":false},"bulk":{"cost":4}}')!
  expect(rates.rows.find(r => r.key === 'read')?.rate).toEqual({
    guests: false,
    accounts: true,
    cost: 1,
  })
  const next = rates.update('read', { cost: 0 })
  expect(classEditor(next)?.rows.find(r => r.key === 'read')?.rate).toEqual({
    guests: false,
    accounts: true,
    cost: 0,
  })
  expect(classEditor(next)?.rows.find(r => r.key === 'bulk')?.rate.cost).toBe(4)
  for (const raw of ['null', '[]', '{', '{"read":{"cost":-1}}', '{"bulk":{"accounts":"true"}}'])
    expect(classEditor(raw)).toBeNull()
})

test('the last hour adds counters and identifies local totals', () => {
  const row = { challenges: 11, failed: 0, refused: 1, waits: 1, tokens: 10 }
  const html = renderToStaticMarkup(
    <LastHour
      stats={{
        minutes: [
          { minute: 0, ...row },
          { minute: 1, ...row },
        ],
        scope: 'copy',
        solve_ms_median: null,
      }}
    />
  )
  expect(html).toContain('this server process only')
  expect(html).toContain('>22<')
  expect(html).toContain('>20<')
  expect(html).toContain('No data')
})

test('the network report gives the origin, trust decision and hints', () => {
  const html = renderToStaticMarkup(
    <NetworkDetails
      check={{
        client_address: '192.0.2.2',
        family: 'ipv4',
        via: 'trusted_proxy',
        address_group: '192.0.2.2',
        peer_address: '10.0.0.1',
        peer_trusted: true,
        source: 'proxy-protocol',
        scheme: 'https',
        host: 'chat.example.com',
        proxy_protocol: 'required',
        public_url_pinned: true,
        forward_auth: { enabled: true, preset: 'authentik' },
        page_pass: false,
        trust: { enabled: true, class: 'read', needs_token: true, token: 'general' },
        hints: ['Check the proxy.'],
      }}
    />
  )
  for (const text of [
    'https://chat.example.com',
    '10.0.0.1 (trusted)',
    'authentik',
    'Valid token',
    'Check the proxy.',
    'Copy network check',
  ])
    expect(html).toContain(text)
})
