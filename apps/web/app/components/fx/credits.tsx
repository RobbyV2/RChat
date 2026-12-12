'use client'

import { SectionHeading } from '../controls'
import { Row, Stack } from '../layout'
import { Dialog } from '../ui'

export interface ProjectCredit {
  name: string
  license: string
}

// Build facts and bundled typefaces only. No instance, identity or account inputs.
export function Credits({
  projects,
  close,
}: {
  projects: readonly ProjectCredit[]
  close: () => void
}) {
  return (
    <Dialog title="Credits" onClose={close} compact>
      <Stack gap="md">
        <p className="text-sm">Thanks to everyone who runs an instance.</p>
        <Stack gap="xs">
          <SectionHeading>Typefaces</SectionHeading>
          <p className="text-sm">Pixelify Sans · The Pixelify Sans Project Authors</p>
          <p className="text-sm">Silkscreen · The Silkscreen Project Authors</p>
          <p className="text-xs text-on-surface-variant">Both use the SIL Open Font License 1.1.</p>
        </Stack>
        <Stack gap="xs">
          <SectionHeading>Open source projects</SectionHeading>
          <Stack as="ul" gap="xs" divided>
            {projects.map(({ name, license }) => (
              <Row key={name} as="li" gap="xs" justify="between" wrap>
                <bdi className="min-w-0 break-all text-sm">{name}</bdi>
                <span className="text-xs text-on-surface-variant">{license}</span>
              </Row>
            ))}
          </Stack>
        </Stack>
      </Stack>
    </Dialog>
  )
}
