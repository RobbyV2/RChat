'use client'

import { Covered } from '../covered'
import type { ReactNode } from 'react'
import { Lock } from 'lucide-react'
import { patchFor, shownValue, sourceOf } from '../../lib/admin_config'
import type { AdminRow } from '../../lib/admin_rows'
import { useApplyConfig, useControl, useConfigStore } from './config_state'
import { Button } from '../controls'
import { ROW_INSET } from '../../lib/layout'
import { Inset, Row } from '../layout'

// One line of the note: inset like the row above it, or `flush` with the box it sits in.
function Line({
  source,
  flush,
  children,
}: {
  source: string
  flush: boolean
  children: ReactNode
}) {
  const line = (
    <p data-source={source} className="text-xs text-on-surface-variant">
      <Row as="span" gap="sm" wrap>
        {children}
      </Row>
    </p>
  )
  if (flush) return line
  return (
    <Inset pad={ROW_INSET.pad} inset="sides">
      {line}
    </Inset>
  )
}

export function FileLock() {
  const path = useConfigStore(s => s.config?.file?.path)
  return (
    <>
      <Lock size={14} aria-hidden className="shrink-0" />
      <span className="min-w-0 break-words">
        Set in the config file
        {path && (
          <>
            {' '}
            (
            <Covered as="code" what="value">
              {path}
            </Covered>
            )
          </>
        )}
      </span>
    </>
  )
}

// Where a row's value comes from, under the row: pinned by the server config, the same as it,
// or different from it with a way to take the config's value.
export function SourceNote({ row, flush = false }: { row: AdminRow; flush?: boolean }) {
  const control = useControl(row.key)
  const apply = useApplyConfig()
  if (!control) return null
  const options = row.kind === 'choice' ? row.options : []
  switch (sourceOf(control)) {
    case 'file':
      return (
        <Line source="file" flush={flush}>
          <FileLock />
        </Line>
      )
    case 'none':
      return null
    case 'pinned':
      return (
        <Line source="pinned" flush={flush}>
          <Lock size={14} aria-hidden className="shrink-0" />
          <span className="min-w-0 break-words">
            Set in the server config (<code className="font-mono">{control.env}</code>)
          </span>
        </Line>
      )
    case 'same':
      return (
        <Line source="same" flush={flush}>
          From server config
        </Line>
      )
    case 'differs': {
      const said = shownValue(control.config ?? '', options)
      return (
        <Line source="differs" flush={flush}>
          <span className="min-w-0 break-words">
            Server config says{' '}
            {row.kind === 'names' || row.kind === 'link' ? (
              <Covered what="value">{said}</Covered>
            ) : (
              said
            )}
            .
          </span>
          {patchFor(control.key, control.config ?? '') !== null && (
            <Button onClick={() => apply([control])} place="shrink-0">
              Use it
            </Button>
          )}
        </Line>
      )
    }
  }
}
