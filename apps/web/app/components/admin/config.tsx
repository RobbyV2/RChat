'use client'

import { Covered } from '../covered'
import { useState } from 'react'
import {
  CONFIG_FILTERS,
  differing,
  filterControls,
  limitChanged,
  limitValue,
  patchFor,
  shownValue,
  sourceOf,
  summaryLine,
  type ConfigFilter,
} from '../../lib/admin_config'
import { databaseRows } from '../../lib/database_rows'
import { securityControl } from '../../lib/admin/security'
import { adminRow } from '../../lib/admin_rows'
import { ROW_INSET } from '../../lib/layout'
import { useStore } from '../../lib/store'
import type { AdminConfig, ConfigControl } from '../../lib/types'
import { PageGroups, PageRow } from '../settings_page'
import { Chips } from '../ui'
import { useApplyConfig, useConfigLoad } from './config_state'
import { ConfigFile } from './config_file'
import { ServerPlugins } from './server_plugins'
import { Loaded } from '../loaded'
import { Button, Pill } from '../controls'
import { Grid, Inset, Row, Stack } from '../layout'

// Controls whose values are usernames or server names.
const NAMES = new Set([
  'server_creators',
  'application_registrants',
  'default_servers',
  'sso_group_profiles',
  'sso_unmatched',
  'vanity_codes_blocked',
])

export const controlLabel = (c: ConfigControl) => adminRow(c.key)?.label ?? c.key

export const CAP_NOTE =
  'A lower value in the server config removes files older than it at the next start.'

function Control({ control, signOn }: { control: ConfigControl; signOn?: boolean }) {
  const openAdmin = useStore(s => s.openAdmin)
  const apply = useApplyConfig()
  const row = adminRow(control.key)
  const options = row?.kind === 'choice' ? row.options : []
  const source = sourceOf(control)
  const names = NAMES.has(control.key)
  const where =
    row?.kind === 'link'
      ? row.to === 'profiles'
        ? 'profiles'
        : 'servers'
      : row && securityControl(row)
        ? 'security'
        : 'features'
  return (
    <PageRow id={`config-${control.key}`}>
      <Inset {...ROW_INSET} border="bottom" place="h-full">
        <Row gap="sm" lineGap="2xs" wrap align="start">
          <Stack gap="2xs" place="grow basis-48">
            <Row gap="xs" wrap>
              <span className="min-w-0 text-sm break-words">{controlLabel(control)}</span>
              {source === 'file' && <Pill tone="outline">Config file · Locked</Pill>}
              {source === 'pinned' && <Pill tone="outline">Pinned</Pill>}
              {source === 'differs' && <Pill tone="outline">Differs</Pill>}
            </Row>
            <code className="font-mono text-xs break-all text-on-surface-variant">
              {control.env}
            </code>
            <Grid
              as="dl"
              cols={{ base: 1, sm: 2 }}
              gap="sm"
              lineGap="3xs"
              text="xs"
              look="wrap-anywhere"
            >
              {control.source && (
                <>
                  <dt className="text-on-surface-variant">Source</dt>
                  <dd>{sourceLabel[control.source] ?? control.source}</dd>
                </>
              )}
              <dt className="text-on-surface-variant">Value</dt>
              <Covered as="dd" what="value" on={names} look="break-words">
                {shownValue(control.value, options)}
              </Covered>
              <dt className="text-on-surface-variant">Server config</dt>
              <Covered
                as="dd"
                what="value"
                on={names && control.config !== null}
                look="break-words"
              >
                {control.config === null ? 'Not set' : shownValue(control.config, options)}
              </Covered>
            </Grid>
            {control.key === 'upload_expiry_max_days' && (
              <p className="text-xs text-on-surface-variant">{CAP_NOTE}</p>
            )}
          </Stack>
          <Row gap="2xs" wrap justify="end" place="ml-auto" look="empty:hidden">
            {source === 'differs' && patchFor(control.key, control.config ?? '') !== null && (
              <Button onClick={() => apply([control])}>Use server config</Button>
            )}
            {row && (where !== 'profiles' || signOn) && (
              <Button onClick={() => openAdmin(where, null, control.key)}>
                {where === 'profiles'
                  ? 'Show in Access profiles'
                  : where === 'servers'
                    ? 'Show in Servers'
                    : where === 'security'
                      ? 'Show in Security'
                      : 'Show in Features'}
              </Button>
            )}
          </Row>
        </Row>
      </Inset>
    </PageRow>
  )
}

const sourceLabel: Record<string, string> = {
  file: 'Config file',
  pinned: 'Server config (pinned)',
  env: 'Server config',
  page: 'Admin page',
  default: 'Default',
}

// Every control with its name in the server config, its value there and whether it is pinned,
// and the limits, which only the config sets.
export function ConfigSection() {
  return (
    <Loaded
      load={useConfigLoad()}
      what="the server config"
      empty="The server config is not shown here."
    >
      {config => <ConfigBody config={config} />}
    </Loaded>
  )
}

function ConfigBody({ config }: { config: AdminConfig }) {
  const push = useStore(s => s.instance?.features?.web_push)
  const plugins = useStore(s => !!s.instance?.plugins?.length)
  const apply = useApplyConfig()
  const [filter, setFilter] = useState<ConfigFilter>('all')
  const all = differing(config)
  const shown = filterControls(config.controls, filter)
  return (
    <Stack gap="lg">
      {plugins && <ServerPlugins />}
      <Inset pad={ROW_INSET.pad} inset="sides" gap="sm">
        <p className="text-sm text-on-surface-variant">
          {summaryLine(config)}. Pinned settings follow the server config and can&apos;t be changed
          here.
        </p>
        <Row gap="sm" wrap>
          <Chips
            compact
            label="Show"
            value={filter}
            options={CONFIG_FILTERS}
            onChange={setFilter}
          />
          <Button
            variant={all.length ? 'filled' : 'text'}
            size="md"
            disabled={all.length === 0}
            onClick={() =>
              apply(
                all,
                `Set ${all.length === 1 ? '1 setting' : `${all.length} settings`} to what the server config says: ${all.map(controlLabel).join(', ')}.`
              )
            }
            place="ml-auto"
          >
            Use server config for all
          </Button>
        </Row>
      </Inset>
      <PageGroups
        groups={[
          config.file && {
            label: 'Config file',
            body: <ConfigFile file={config.file} />,
          },
          push &&
            filter === 'all' && {
              label: 'Browser push services',
              body: (
                <Inset pad={ROW_INSET.pad} inset="sides" text="sm">
                  {config.push_services_used?.length ? (
                    <ul>
                      {config.push_services_used.map(origin => (
                        <li key={origin} className="break-all">
                          {origin}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="text-sm text-on-surface-variant">
                      No devices registered a browser push service.
                    </p>
                  )}
                </Inset>
              ),
            },
          push &&
            filter === 'all' &&
            config.mobile_push_applications && {
              label: 'Mobile push services',
              body: (
                <Inset pad={ROW_INSET.pad} inset="sides" gap="2xs">
                  {config.mobile_push_applications.apns && (
                    <p className="text-sm break-all">
                      Apple bundle: {config.mobile_push_applications.apns}
                    </p>
                  )}
                  {config.mobile_push_applications.fcm && (
                    <p className="text-sm break-all">
                      Firebase project: {config.mobile_push_applications.fcm}
                    </p>
                  )}
                  {!config.mobile_push_applications.apns &&
                    !config.mobile_push_applications.fcm && (
                      <p className="text-sm text-on-surface-variant">
                        No signed mobile app is configured on this site.
                      </p>
                    )}
                </Inset>
              ),
            },
          {
            label: 'Settings',
            body: (
              <Grid cols="cards" gap="sm" lineGap="none">
                {shown.length === 0 && (
                  <Inset pad={ROW_INSET.pad} inset="sides" as="p" text="sm" ink="muted">
                    None.
                  </Inset>
                )}
                {shown.map(c => (
                  <Control key={c.key} control={c} signOn={config.sso_rules_enabled} />
                ))}
              </Grid>
            ),
          },
          filter === 'all' && {
            label: 'Limits',
            body: (
              <Stack gap="2xs">
                <Inset pad={ROW_INSET.pad} inset="sides" as="p" text="sm" ink="muted">
                  Limits are set in the server config. Restart to change.
                </Inset>
                <Grid cols="cards" gap="sm" lineGap="none">
                  {config.limits.map(l => (
                    <PageRow key={l.env} id={`limit-${l.env}`}>
                      <Inset {...ROW_INSET} gap="3xs" border="bottom" place="h-full">
                        <Row gap="md" align="baseline">
                          <code className="min-w-0 flex-1 font-mono text-xs break-all">
                            {l.env}
                          </code>
                          <span className="text-sm">{limitValue(l)}</span>
                        </Row>
                        <span className="text-xs text-on-surface-variant">
                          {[
                            limitChanged(l) && l.default !== null ? `Default ${l.default}` : null,
                            l.range === '' ? null : `Range ${l.range}`,
                          ]
                            .filter(Boolean)
                            .join(', ') || 'Default'}
                        </span>
                        {l.profiles?.map(p => (
                          <Covered as="p" what="value" key={p.profile} look="text-xs break-words">
                            {p.profile} · {p.value}
                          </Covered>
                        ))}
                      </Inset>
                    </PageRow>
                  ))}
                </Grid>
              </Stack>
            ),
          },
          filter === 'all' &&
            config.database && {
              label: 'Database',
              body: (
                <Inset pad={ROW_INSET.pad} inset="sides" gap="sm">
                  <p className="text-sm text-on-surface-variant">On this copy</p>
                  <Grid as="dl" cols="thirds" gap="md" lineGap="sm" text="sm">
                    {databaseRows(config.database).map(([label, value]) => (
                      <div key={label} className="contents">
                        <dt className="break-words text-on-surface-variant">{label}</dt>
                        <dd className="break-words">{value}</dd>
                      </div>
                    ))}
                  </Grid>
                </Inset>
              ),
            },
        ]}
      />
    </Stack>
  )
}
