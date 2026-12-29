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
import { ROW_INSET } from '../../lib/layout'
import { Button, TextField } from '../controls'
import { Grid, Inset, Row, Stack } from '../layout'
import { PageHeading, PageRow } from '../settings_page'
import { FieldError } from '../ui'
import { useAction } from '../loaded'

// The compliance archive's export by a range of days, while a compliance service is registered.
export function ComplianceExport() {
  const owner = useAccount()
  const registered = useStore(s => s.settings.e2ee_compliance_key !== null)
  const today = utcDay(time().now())
  const [from, setFrom] = useState(today)
  const [to, setTo] = useState(today)
  const { busy, error, run: runAction } = useAction()
  const problem = rangeProblem(from, to)
  const download = () => {
    void runAction(
      () =>
        blobOf(owner, `${apiBaseOf(owner)}${exportPath(from, to)}`)
          .then(blob => blob.text())
          .then(
            text => void sharing(owner).saveFile(exportName(from, to), text, 'application/x-ndjson')
          ),
      {
        guard: owner.lifetime.inSession,
        text: (e: unknown) => (missing(e) ? COMPLIANCE_ELSEWHERE : errorText(e)),
      }
    )
  }
  return (
    <PageRow id="compliance">
      <Stack gap="2xs" as="section">
        <PageHeading>{COMPLIANCE_TITLE}</PageHeading>
        <Inset pad={ROW_INSET.pad} inset="sides" gap="sm" look="wrap-anywhere">
          <p className="text-sm text-on-surface-variant">
            {registered ? COMPLIANCE_LINE : COMPLIANCE_OFF}
          </p>
          {registered && (
            <>
              <Grid cols="cards" gap="sm">
                <label className="min-w-0 text-xs text-on-surface-variant">
                  <Stack as="span" gap="2xs">
                    From (UTC)
                    <TextField
                      type="date"
                      value={from}
                      max={to || undefined}
                      onChange={e => setFrom(e.target.value)}
                      named="outside"
                    />
                  </Stack>
                </label>
                <label className="min-w-0 text-xs text-on-surface-variant">
                  <Stack as="span" gap="2xs">
                    To (UTC)
                    <TextField
                      type="date"
                      value={to}
                      min={from || undefined}
                      onChange={e => setTo(e.target.value)}
                      named="outside"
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
        </Inset>
      </Stack>
    </PageRow>
  )
}
