'use client'

import type { AboutGlyph } from '../lib/place/about'
import { P2pServerGlyph } from './p2p/p2p_server_glyph'
import { ServerIcon } from './server_about'
import { ServerGlyph } from './server_rail'

export function AboutIcon({ glyph, animate = false }: { glyph: AboutGlyph; animate?: boolean }) {
  if (glyph.kind === 'hosted')
    return <ServerGlyph name={glyph.server} displayName={glyph.displayName} animate={animate} />
  return (
    <P2pServerGlyph pic={glyph.pic} animate={animate}>
      <ServerIcon seed={glyph.seed} name={glyph.name} kind={glyph.icon} color={glyph.color} />
    </P2pServerGlyph>
  )
}
