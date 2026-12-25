import type { CSSProperties, ReactNode } from 'react';
import './perspective-book.css';

export type PerspectiveBookSize = 'sm' | 'default' | 'lg';
export type PerspectiveBookCoverStyle = 'accent' | 'black' | 'grey' | 'image';

export interface PerspectiveBookProps {
  children: ReactNode;
  size?: PerspectiveBookSize;
  className?: string;
  /** Render the cloth/paper grain SVG overlay on non-photo covers. */
  textured?: boolean;
  coverStyle?: PerspectiveBookCoverStyle;
  coverImage?: string;
  /** Hue (0-359) used to tint accent covers and the matching back face. */
  hue?: number;
}

/**
 * Spell UI-inspired 3D CSS PerspectiveBook.
 *
 * Anatomy: perspective scene → preserve-3d body → hardcover front (`cover`),
 * recessed page block on the right (`pages`) and matching back cover (`back`).
 * Content sits on the cover plane so titles stay 3D-aligned while remaining
 * selectable. Hover/focus rotates the whole book toward the reader; the tilt
 * is disabled under `prefers-reduced-motion`.
 */
export function PerspectiveBook({
  children,
  size = 'default',
  className = '',
  textured = false,
  coverStyle = 'accent',
  coverImage,
  hue = 205,
}: PerspectiveBookProps) {
  const hasImage = coverStyle === 'image' && !!coverImage;
  const showTexture = textured && !hasImage;
  const classes = [
    'perspective-book',
    size !== 'default' ? `perspective-book--${size}` : '',
    className,
  ]
    .filter(Boolean)
    .join(' ');

  return (
    <div
      className={classes}
      data-slot="perspective-book"
      data-size={size}
      data-cover={coverStyle}
      data-textured={showTexture ? 'true' : 'false'}
      style={{ '--book-hue': String(hue) } as CSSProperties}
    >
      <div className="perspective-book__body">
        <div className="perspective-book__back" aria-hidden="true" />
        <div className="perspective-book__pages" aria-hidden="true">
          <span className="perspective-book__pages-lines" />
        </div>
        <div className="perspective-book__cover">
          {hasImage ? (
            <img
              className="perspective-book__cover-image"
              src={coverImage}
              alt=""
              draggable={false}
            />
          ) : null}
          {showTexture ? <span className="perspective-book__texture" aria-hidden="true" /> : null}
          <span className="perspective-book__spine" aria-hidden="true" />
          <span className="perspective-book__sheen" aria-hidden="true" />
          <div className="perspective-book__content">{children}</div>
        </div>
      </div>
    </div>
  );
}
