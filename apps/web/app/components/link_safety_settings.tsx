'use client'

import { X } from 'lucide-react'
import { useStore } from '../lib/store'
import { forgetSite } from '../lib/link_safety'
import { PREVIEW_MODES } from '../lib/link_previews'
import { Choice } from './friends'
import { SettingNotes, SettingSwitch } from './settings_fields'
import { IconButton } from './controls'
import { Row, Stack, Surface } from './layout'
import { sectionCls } from './ui'
import { notAName } from '../lib/names'

// Settings > Privacy: the external link warning, tracking parameters, and trusted domains.
export function LinkSafetySection() {
  const prefs = useStore(s => s.linkPrefs)
  const setLinkPrefs = useStore(s => s.setLinkPrefs)
  const mode = useStore(s => (s.me && !s.guest ? s.previewMode : undefined))
  const setPreviewMode = useStore(s => s.setPreviewMode)
  return (
    <>
      <p className={sectionCls}>Links</p>
      <Stack gap="2xs">
        <SettingSwitch
          label="Warn before opening external links"
          hint="Links in other people's messages ask before they open another site."
          value={prefs.warn}
          onChange={warn => setLinkPrefs({ ...prefs, warn })}
        />
        <SettingSwitch
          label="Strip tracking parameters when sending"
          hint="Takes utm_ and similar parameters off links in your messages."
          value={prefs.strip}
          onChange={strip => setLinkPrefs({ ...prefs, strip })}
        />
      </Stack>
      <p className={sectionCls}>Link previews in P2P messages</p>
      <Stack gap="2xs" data-preview-mode>
        <Choice
          label="Build previews for links you send"
          value={mode}
          options={PREVIEW_MODES}
          onChange={setPreviewMode}
        />
        <SettingNotes>
          <p className="text-sm text-on-surface-variant">
            Your site builds the preview, so it learns the link. People who read the message ask
            nobody. Ask adds a preview only when you press Add preview.
          </p>
        </SettingNotes>
      </Stack>
      <p className={sectionCls}>Trusted link domains</p>
      {prefs.trusted.length === 0 ? (
        <SettingNotes>
          <p className="text-sm text-on-surface-variant">
            No trusted domains. Check &quot;Always trust&quot; in a link warning to add one.
          </p>
        </SettingNotes>
      ) : (
        <Stack as="ul" gap="none" data-trusted-domains>
          {prefs.trusted.map(host => (
            <li key={host} className="rounded-xl hover:bg-surface-container">
              <Surface pad="sm" inset="bar" tone="plain">
                <Row gap="sm">
                  <span className="min-w-0 flex-1 truncate font-mono text-sm text-on-surface">
                    {host}
                  </span>
                  <IconButton
                    icon={X}
                    label={notAName(`Remove ${host}`)}
                    onClick={() => setLinkPrefs(forgetSite(prefs, host))}
                  />
                </Row>
              </Surface>
            </li>
          ))}
        </Stack>
      )}
    </>
  )
}
