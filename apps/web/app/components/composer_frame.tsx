import type { ComponentPropsWithRef, HTMLAttributes, ReactNode } from 'react'
import { Plus } from 'lucide-react'
import { composerTextLook } from '../lib/controls'
import { IconButton } from './controls'
import { Dock, Inset, Row, Surface } from './layout'

type FrameProps = Pick<HTMLAttributes<HTMLElement>, 'role' | 'onMouseDown'> & {
  children: ReactNode
  [data: `data-${string}`]: string | boolean | undefined
}

// Textareas clip a long placeholder mid-letter in some browsers. Keep the full
// destination as the accessible name and let an ordinary text line ellipsize.
export function ComposerInput({
  placeholder,
  ...props
}: Omit<ComponentPropsWithRef<'textarea'>, 'className'> & { placeholder: string }) {
  return (
    <div data-composer-entry className="relative min-w-0 flex-1 self-center">
      <textarea
        {...props}
        aria-label={placeholder}
        placeholder={placeholder}
        className={composerTextLook}
      />
      <span
        aria-hidden
        data-composer-hint
        className="pointer-events-none absolute inset-x-0 top-1/2 hidden -translate-y-1/2 truncate text-base text-on-surface-variant select-none peer-placeholder-shown:block md:text-sm"
      >
        {placeholder}
      </span>
    </div>
  )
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
