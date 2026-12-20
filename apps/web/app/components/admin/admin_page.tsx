'use client'

import { useMemo } from 'react'
import {
  AppWindow,
  Cpu,
  Flag,
  KeyRound,
  LayoutDashboard,
  Palette,
  ScrollText,
  Server,
  ShieldCheck,
  SlidersHorizontal,
  ToggleRight,
  TriangleAlert,
  Users,
  type LucideIcon,
} from 'lucide-react'
import { powRow, powSearch } from '../../lib/admin_pow'
import { PowSection } from './pow'
import { BRAND_ROWS } from '../../lib/admin_brand'
import { adminRow, featureSearchRows } from '../../lib/admin_rows'
import { useStore } from '../../lib/store'
import type { AdminSection } from '../../lib/view'
import { SettingsPage, type PageSection } from '../settings_page'
import { ApplicationsSection, ApplicationPage } from './applications'
import { AuditSection } from './audit'
import { BRAND_IMAGE_ROWS, BrandingSection } from './branding'
import { ConfigSection, controlLabel } from './config'
import { useConfigStore, useConfigSync } from './config_state'
import { DangerSection } from './danger'
import { EncryptionSection } from './encryption'
import { ComplianceExport } from './compliance'
import { COMPLIANCE_LINE, COMPLIANCE_TITLE } from '../../lib/admin_compliance'
import { FeaturesSection } from './features'
import { OverviewSection, OverviewSummary } from './overview'
import { ReportPage, ReportsSection } from './reports'
import { ServerPage, ServersSection } from './servers'
import { SecuritySection } from './security'
import { UserPage, UsersSection } from './users'

const SECTIONS: Record<AdminSection, { label: string; icon: LucideIcon }> = {
  overview: { label: 'Overview', icon: LayoutDashboard },
  features: { label: 'Features', icon: ToggleRight },
  branding: { label: 'Branding', icon: Palette },
  users: { label: 'Users', icon: Users },
  security: { label: 'Security', icon: ShieldCheck },
  pow: { label: 'Proof of work', icon: Cpu },
  servers: { label: 'Servers', icon: Server },
  applications: { label: 'Applications', icon: AppWindow },
  audit: { label: 'Audit log', icon: ScrollText },
  reports: { label: 'Reports', icon: Flag },
  config: { label: 'Config', icon: SlidersHorizontal },
  encryption: { label: 'Encryption', icon: KeyRound },
  danger: { label: 'Danger zone', icon: TriangleAlert },
}

const isSection = (id: string | null): id is AdminSection =>
  id !== null && Object.hasOwn(SECTIONS, id)

function Page() {
  const place = useStore(s => s.adminPage)
  const openAdmin = useStore(s => s.openAdmin)
  const closeAdmin = useStore(s => s.closeAdmin)
  const item = place?.item ?? null
  const config = useConfigStore(s => s.config)
  useConfigSync(place !== null)
  const sections = useMemo((): PageSection[] => {
    const body: Record<AdminSection, PageSection['render']> = {
      overview: () => <OverviewSection />,
      features: () => <FeaturesSection />,
      branding: () => <BrandingSection />,
      users: () => (item === null ? <UsersSection /> : <UserPage key={item} username={item} />),
      security: () => <SecuritySection />,
      pow: () => <PowSection />,
      servers: () => (item === null ? <ServersSection /> : <ServerPage key={item} name={item} />),
      applications: () =>
        item === null ? <ApplicationsSection /> : <ApplicationPage key={item} id={item} />,
      audit: () => <AuditSection />,
      reports: () => (item === null ? <ReportsSection /> : <ReportPage key={item} id={item} />),
      config: () => <ConfigSection />,
      encryption: () => (
        <>
          <EncryptionSection />
          <ComplianceExport />
        </>
      ),
      danger: () => <DangerSection />,
    }
    return (Object.keys(SECTIONS) as AdminSection[]).map(id => ({
      id,
      ...SECTIONS[id],
      rows:
        id === 'security' || id === 'applications'
          ? featureSearchRows().filter(r => r.section === id)
          : id === 'features'
            ? [
                ...featureSearchRows().filter(r => r.section === 'features'),
                {
                  section: 'features',
                  group: 'P2P',
                  id: 'p2p_all',
                  label: 'Turn off all P2P',
                  line: 'Peer-to-peer, P2P attachments and P2P backups in one change.',
                },
              ]
            : id === 'branding'
              ? [
                  ...BRAND_ROWS.map(r => ({
                    section: 'branding',
                    id: r.key,
                    label: r.label,
                    line: r.line,
                    keywords: r.keywords,
                    env: r.env,
                  })),
                  {
                    section: 'branding',
                    id: 'announcements',
                    label: 'Announcements',
                    line: 'Publish or schedule an instance announcement.',
                    keywords: ['banner', 'schedule'],
                  },
                  ...BRAND_IMAGE_ROWS.map(r => ({ section: 'branding', ...r })),
                ]
              : id === 'servers'
                ? [
                    ...featureSearchRows().filter(r => r.section === 'servers'),
                    {
                      section: 'servers',
                      id: 'create_server',
                      label: 'Create a server',
                      line: 'Makes a server for an account, with an owner you pick.',
                    },
                    {
                      section: 'servers',
                      id: 'builtin_server',
                      label: 'Built-in server',
                      line: 'Rename or delete the server every instance starts with.',
                    },
                    {
                      section: 'servers',
                      id: 'published_p2p',
                      label: 'Published P2P servers',
                      line: 'P2P servers that members published here through the bridge.',
                    },
                  ]
                : id === 'config'
                  ? [
                      ...(config?.controls ?? [])
                        .filter(c => !adminRow(c.key) && !powRow(c.key))
                        .map(c => ({
                          section: 'config',
                          group: 'Settings',
                          id: `config-${c.key}`,
                          label: controlLabel(c),
                          env: c.env,
                        })),
                      ...(config?.limits ?? []).map(l => ({
                        section: 'config',
                        group: 'Limits',
                        id: `limit-${l.env}`,
                        label: l.env,
                        env: l.env,
                      })),
                    ]
                  : id === 'encryption'
                    ? [
                        {
                          section: 'encryption',
                          id: 'keys',
                          label: 'Encryption keys',
                          line: 'Where the keys come from, their fingerprints and the backup warning.',
                        },
                        {
                          section: 'encryption',
                          id: 'compliance',
                          label: COMPLIANCE_TITLE,
                          line: COMPLIANCE_LINE,
                        },
                      ]
                    : id === 'danger'
                      ? [
                          {
                            section: 'danger',
                            id: 'delete_message',
                            label: 'Delete a message',
                            line: 'Removes one message for everyone, by its id.',
                          },
                        ]
                      : id === 'pow'
                        ? powSearch
                        : undefined,
      render: body[id],
    }))
  }, [item, config])
  if (!place) return null
  return (
    <SettingsPage
      title="Site administration"
      sections={sections}
      active={place.section}
      row={place.row}
      heading={item === null ? undefined : place.section === 'reports' ? `Report ${item}` : item}
      headingName={place.section !== 'reports'}
      summary={<OverviewSummary />}
      onSection={(id, row) => openAdmin(isSection(id) ? id : null, null, row ?? null)}
      onBack={item === null ? undefined : () => openAdmin(place.section)}
      onClose={closeAdmin}
    />
  )
}

export default Page
