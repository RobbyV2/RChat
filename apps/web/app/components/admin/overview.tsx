'use client'
import { useConn } from '../../lib/client/react'
import { useEffect } from 'react'
import { summaryLine } from '../../lib/admin_config'
import { adminRow } from '../../lib/admin_rows'
import { useStore } from '../../lib/store'
import type { RelayStatus } from '../../lib/types'
import { useConfigStore } from './config_state'
import { Button, ListRow } from '../controls'
import { Grid, Inset, Row, RowText, Stack, Surface } from '../layout'
import { ROW_INSET } from '../../lib/layout'
import { AdminFacts } from './facts'

// The name of the stored sign-up choice.
const useSignUp = () => {
  const registration = useStore(s => s.settings.registration)
  const row = adminRow('registration')
  const options = row?.kind === 'choice' ? row.options : []
  return options.find(o => o.value === registration)?.label ?? registration
}

const count = (n: number, one: string, many: string) =>
  `${n.toLocaleString()} ${n === 1 ? one : many}`

const useCounts = () => {
  const overview = useStore(s => s.adminOverview)
  const load = useStore(s => s.loadAdminOverview)
  useEffect(() => {
    void load()
  }, [load])
  return overview
}

// What the list of sections shows on top on narrow screens.
export function OverviewSummary() {
  const signUp = useSignUp()
  const overview = useCounts()
  const openAdmin = useStore(s => s.openAdmin)
  return (
    <Inset {...ROW_INSET} text="sm">
      <Row gap="sm" wrap>
        <RowText
          layout="wrap"
          label={`Sign-up: ${signUp}`}
          line={
            overview && (
              <>
                {count(overview.user_count, 'account', 'accounts')} ·{' '}
                {count(overview.server_count, 'server', 'servers')}
              </>
            )
          }
        />
        <Button label="Change sign-up" onClick={() => openAdmin('features', null, 'registration')}>
          Change
        </Button>
      </Row>
    </Inset>
  )
}

const relayRows = (relay: RelayStatus): [string, string][] =>
  relay.enabled
    ? [
        ['Relay', relay.turn ? 'On (STUN and TURN)' : 'On (STUN only)'],
        ['Relay UDP port', relay.port === null ? 'Unknown' : String(relay.port)],
        [
          'Relay allocations',
          relay.allocations === null ? 'Runs in another process' : String(relay.allocations),
        ],
      ]
    : [['Relay', 'Off']]

export function OverviewSection() {
  const conn = useConn()
  const signUp = useSignUp()
  const overview = useCounts()
  const sfu = useStore(s => s.settings.sfu)
  const openAdmin = useStore(s => s.openAdmin)
  const config = useConfigStore(s => s.config)
  const info = conn.info
  const facts: [string, string][] = [
    ...(info
      ? ([
          ['Version', info.version],
          ['API version', info.api_version],
        ] as [string, string][])
      : []),
    ...(overview?.relay ? relayRows(overview.relay) : []),
    ['Media server', sfu ? 'On' : 'Off'],
  ]
  const temporary = overview?.temporary_count
  return (
    <Stack gap="sm">
      <Surface tone="base" radius="lg" pad="none">
        <Grid cols="cards" gap="none">
          <ListRow
            chevron
            wrap
            label="Sign-up"
            description={signUp}
            onClick={() => openAdmin('features', null, 'registration')}
          />
          {config && (
            <ListRow
              chevron
              wrap
              label="Server config"
              description={summaryLine(config)}
              onClick={() => openAdmin('config')}
            />
          )}
          {overview ? (
            <>
              <ListRow
                chevron
                wrap
                label={count(overview.user_count, 'account', 'accounts')}
                description={
                  temporary !== undefined && (
                    <>
                      Temporary passwords ·{' '}
                      {temporary === 0
                        ? 'None waiting'
                        : `${temporary.toLocaleString()} not changed yet`}
                    </>
                  )
                }
                onClick={() => openAdmin('users')}
              />
              <ListRow
                chevron
                wrap
                label={count(overview.server_count, 'server', 'servers')}
                onClick={() => openAdmin('servers')}
              />
            </>
          ) : (
            <Inset {...ROW_INSET} text="sm" ink="muted">
              Loading
            </Inset>
          )}
        </Grid>
      </Surface>
      <AdminFacts facts={facts} />
    </Stack>
  )
}
