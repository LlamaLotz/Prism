import { useEffect, useRef } from 'react';

/**
 * Compact accessible checkbox used by the notebook source chooser tree.
 * Native checkbox elements expose the mixed state through `indeterminate`,
 * which screen readers announce as "mixed" and keyboard users toggle with
 * Space. Click/pointer/drag events stop propagation so the surrounding note or
 * folder row keeps its own select/expand behavior.
 */
export function SourceChooserCheckbox({
  checked,
  indeterminate = false,
  disabled = false,
  ariaLabel,
  title,
  onChange,
}: {
  checked: boolean;
  indeterminate?: boolean;
  disabled?: boolean;
  ariaLabel: string;
  title?: string;
  onChange: (checked: boolean) => void;
}) {
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (ref.current) ref.current.indeterminate = indeterminate && !checked;
  }, [indeterminate, checked]);
  return (
    <input
      ref={ref}
      type="checkbox"
      className="source-choice"
      data-source-choice=""
      checked={checked}
      disabled={disabled}
      aria-label={ariaLabel}
      title={title ?? ariaLabel}
      onChange={event => onChange(event.currentTarget.checked)}
      onClick={event => event.stopPropagation()}
      onPointerDown={event => event.stopPropagation()}
      onMouseDown={event => event.stopPropagation()}
      onDoubleClick={event => event.stopPropagation()}
      onDragStart={event => event.stopPropagation()}
    />
  );
}
