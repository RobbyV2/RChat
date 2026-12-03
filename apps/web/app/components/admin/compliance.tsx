'use client'

import { useState } from 'react'
import { Download } from 'lucide-react'
import {
  COMPLIANCE_ELSEWHERE,
  COMPLIANCE_LINE,
  COMPLIANCE_OFF,
  COMPLIANCE_TITLE,
  exportName,
  exportPath,
  rangeProblem,
  utcDay,
} from '../../lib/admin_compliance'
import { apiBaseOf, blobOf } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import { time } from '../../lib/platform/time'
import { errorText, useStore } from '../../lib/store'
import { missing } from '../../lib/api_errors'
import { Button, SectionHeading } from '../controls'
import { Grid, Row, Stack, Surface } from '../layout'
import { PageRow } from '../settings_page'
import { FieldError, fieldCls } from '../ui'

// The compliance archive's export by a range of days, while a compliance service is registered.
export function ComplianceExport() {
  const owner = useAccount()
  const registered = useStore(s => s.settings.e2ee_compliance_key !== null)
  const today = utcDay(time().now())
  const [from, setFrom] = useState(today)
  const [to, setTo] = useState(today)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const problem = rangeProblem(from, to)
  const download = () => {
    setBusy(true)
    setError(null)
    blobOf(owner, `${apiBaseOf(owner)}${exportPath(from, to)}`)
      .then(blob => blob.text())
      .then(
        text => void sharing(owner).saveFile(exportName(from, to), text, 'application/x-ndjson')
      )
      .catch(
        owner.lifetime.inSession((e: unknown) =>
          setError(missing(e) ? COMPLIANCE_ELSEWHERE : errorText(e))
        )
      )
      .finally(() => setBusy(false))
  }
  return (
    <PageRow id="compliance">
      <Surface tone="plain" pad="sm">
        <Stack gap="sm">
          <SectionHeading as="p">{COMPLIANCE_TITLE}</SectionHeading>
          <p className="text-sm text-on-surface-variant">
            {registered ? COMPLIANCE_LINE : COMPLIANCE_OFF}
          </p>
          {registered && (
            <>
              <Grid cols={{ base: 1, sm: 2 }} gap="sm">
                <label className="min-w-0 text-xs text-on-surface-variant">
                  <Stack as="span" gap="2xs">
                    From (UTC)
                    <input
                      type="date"
                      value={from}
                      max={to || undefined}
                      onChange={e => setFrom(e.target.value)}
                      className={`${fieldCls} w-full`}
                    />
                  </Stack>
                </label>
                <label className="min-w-0 text-xs text-on-surface-variant">
                  <Stack as="span" gap="2xs">
                    To (UTC)
                    <input
                      type="date"
                      value={to}
                      min={from || undefined}
                      onChange={e => setTo(e.target.value)}
                      className={`${fieldCls} w-full`}
                    />
                  </Stack>
                </label>
              </Grid>
              <Row gap="sm">
                <Button onClick={download} disabled={busy || problem !== null}>
                  <Download size={16} aria-hidden />
                  Download
                </Button>
              </Row>
              <FieldError message={error ?? problem} />
            </>
          )}
        </Stack>
      </Surface>
    </PageRow>
  )
}
