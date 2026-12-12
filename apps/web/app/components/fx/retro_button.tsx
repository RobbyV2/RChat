import type { CSSProperties } from 'react'
import { retroButtonLabel, VGA, type RetroButton as Design } from '../../lib/fx/retro_buttons'

// Web buttons are pictures made of text. The emblem and lines have one spoken name.
export function RetroButton({ button }: { button: Design }) {
  const { style, line1, line2, emblem, bg, fg } = button
  return (
    <span
      className={`retro-button retro-${style}`}
      role="img"
      aria-label={retroButtonLabel(button)}
      style={{ '--rb-bg': VGA[bg], '--rb-fg': VGA[fg] } as CSSProperties}
    >
      {emblem && (
        <span className="retro-emblem" aria-hidden="true">
          {emblem}
        </span>
      )}
      <span className="retro-text" aria-hidden="true">
        <span>{line1}</span>
        {line2 && <span>{line2}</span>}
      </span>
    </span>
  )
}
