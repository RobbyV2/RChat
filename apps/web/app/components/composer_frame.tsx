import type { HTMLAttributes, ReactNode } from 'react'
import { Plus } from 'lucide-react'
import { IconButton } from './controls'
import { Dock, Inset, Row, Surface } from './layout'

type FrameProps = Pick<HTMLAttributes<HTMLElement>, 'role' | 'onMouseDown'> & {
  children: ReactNode
  [data: `data-${string}`]: string | boolean | undefined
}

export function ComposerFrame({ children, ...props }: FrameProps) {
  return (
    <Surface
      data-composer-box
      {...props}
      pad="none"
      tone="high"
      radius="hero"
      look="vt-field @container"
      place="relative"
    >
      {children}
    </Surface>
  )
}

export function ClosedComposer({ children, ...props }: FrameProps) {
  return (
    <Dock>
      <ComposerFrame {...props}>
        <Inset pad="sm" inset="line" gap="2xs" row>
          <IconButton icon={Plus} label="Attach files" disabled />
          <Row gap="xs" wrap place="min-w-0 flex-1" text="sm" ink="muted" look="wrap-anywhere">
            {typeof children === 'string' ? (
              <span
                role="textbox"
                aria-label="Message"
                aria-disabled="true"
                aria-readonly="true"
                aria-placeholder={children}
                className="min-w-0 max-w-full text-base wrap-anywhere md:text-sm"
              >
                {children}
              </span>
            ) : (
              children
            )}
          </Row>
        </Inset>
      </ComposerFrame>
    </Dock>
  )
}
