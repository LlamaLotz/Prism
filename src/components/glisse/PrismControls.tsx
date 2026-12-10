import {
  useEffect,
  useId,
  useState,
  type ButtonHTMLAttributes,
  type CSSProperties,
  type HTMLAttributes,
  type InputHTMLAttributes,
  type ReactNode,
} from 'react';
import {
  Button as GlisseButton,
  Glass as GlisseGlass,
  Input as GlisseInput,
  Menu as GlisseMenu,
  Modal as GlisseModal,
  Progress as GlisseProgress,
  RadioGroup as GlisseRadioGroup,
  SearchField as GlisseSearchField,
  SegmentedControl as GlisseSegmented,
  Select as GlisseSelect,
  Slider as GlisseSlider,
  Spinner as GlisseSpinner,
  Stepper as GlisseStepper,
  Switch as GlisseSwitch,
  Toolbar as GlisseToolbar,
  type ButtonProps as GlisseButtonProps,
  type MenuEntry,
  type ToolbarEntry,
} from 'glisse';
import { useGlisseTheme } from './GlisseTheme';

const controlRoot = (adapter: string, active: boolean, className = '') => ({
  ...(active ? { 'data-glisse-control': '', 'data-glisse-adapter': adapter } : {}),
  className: `glisse-control-root ${className}`.trim(),
});

const destructiveInk: CSSProperties = {
  color: 'var(--color-brand-contrast)',
};

/** True only when the active Prism appearance is Liquid Gloss. */
const useGloss = () => useGlisseTheme().active;

/* ------------------------------------------------------------------------- */
/* Button                                                                     */
/* ------------------------------------------------------------------------- */

export type PrismButtonVariant = 'glass' | 'filled' | 'destructive';

export interface PrismButtonProps
  extends Omit<GlisseButtonProps, 'variant' | 'destructive'> {
  variant?: PrismButtonVariant;
}

export const PrismButton = ({
  variant = 'glass',
  icon,
  loading,
  tint,
  size,
  className = '',
  children,
  ...rest
}: PrismButtonProps) => {
  const active = useGloss();
  if (active) {
    return (
      <div {...controlRoot('button', true, className)}>
        <GlisseButton
          variant={variant === 'glass' ? 'glass' : 'filled'}
          destructive={variant === 'destructive'}
          icon={icon}
          loading={loading}
          tint={tint}
          size={size}
          style={variant === 'glass' ? undefined : destructiveInk}
          {...rest}
        >
          {children}
        </GlisseButton>
      </div>
    );
  }

  return (
    <button
      {...(rest as ButtonHTMLAttributes<HTMLButtonElement>)}
      type={rest.type ?? 'button'}
      className={`prism-button prism-button--${variant} ${className}`.trim()}
      disabled={rest.disabled}
    >
      {icon}
      {loading ? <span className="prism-button-busy" aria-hidden="true" /> : null}
      {children}
    </button>
  );
};

/* ------------------------------------------------------------------------- */
/* Switch                                                                     */
/* ------------------------------------------------------------------------- */

export interface PrismSwitchProps {
  checked?: boolean;
  defaultChecked?: boolean;
  onCheckedChange?: (checked: boolean) => void;
  disabled?: boolean;
  className?: string;
  id?: string;
  'aria-label'?: string;
}

export const PrismSwitch = ({
  checked,
  defaultChecked = false,
  onCheckedChange,
  disabled,
  className = '',
  id,
  'aria-label': ariaLabel = 'Toggle',
}: PrismSwitchProps) => {
  const active = useGloss();
  const [inner, setInner] = useState(defaultChecked);
  const on = checked ?? inner;
  const set = (next: boolean) => {
    if (checked === undefined) setInner(next);
    onCheckedChange?.(next);
  };

  if (active) {
    return (
      <div {...controlRoot('switch', true, className)}>
        <GlisseSwitch
          id={id}
          checked={checked}
          defaultChecked={defaultChecked}
          onCheckedChange={onCheckedChange}
          disabled={disabled}
          aria-label={ariaLabel}
        />
      </div>
    );
  }

  return (
    <button
      id={id}
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={ariaLabel}
      disabled={disabled}
      className={`switch-track prism-switch ${className}`.trim()}
      onClick={() => set(!on)}
    >
      <span className="switch-thumb" aria-hidden="true" />
    </button>
  );
};

/* ------------------------------------------------------------------------- */
/* Segmented control                                                          */
/* ------------------------------------------------------------------------- */

export interface PrismSegmentedItem {
  value: string;
  label: ReactNode;
}

export interface PrismSegmentedProps {
  items: PrismSegmentedItem[];
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string) => void;
  size?: 'sm' | 'md' | 'lg';
  className?: string;
  'aria-label'?: string;
}

export const PrismSegmented = ({
  items,
  value,
  defaultValue,
  onValueChange,
  size,
  className = '',
  'aria-label': ariaLabel = 'Options',
}: PrismSegmentedProps) => {
  const active = useGloss();
  const [inner, setInner] = useState(defaultValue ?? items[0]?.value ?? null);
  const current = value !== undefined ? value : inner;
  const choose = (next: string) => {
    if (value === undefined) setInner(next);
    onValueChange?.(next);
  };

  if (active) {
    return (
      <div {...controlRoot('segmented', true, className)}>
        <GlisseSegmented
          items={items}
          value={value}
          defaultValue={defaultValue}
          onValueChange={onValueChange}
          size={size}
          aria-label={ariaLabel}
        />
      </div>
    );
  }

  return (
    <div
      role="tablist"
      aria-label={ariaLabel}
      className={`seg-control prism-segmented ${className}`.trim()}
    >
      {items.map((item) => (
        <button
          key={item.value}
          type="button"
          role="tab"
          aria-selected={item.value === current}
          className={item.value === current ? 'seg-control-item is-active' : 'seg-control-item'}
          onClick={() => choose(item.value)}
        >
          {item.label}
        </button>
      ))}
    </div>
  );
};

/* ------------------------------------------------------------------------- */
/* Select                                                                     */
/* ------------------------------------------------------------------------- */

export interface PrismSelectItem {
  value: string;
  label: string;
  disabled?: boolean;
}

export interface PrismSelectProps {
  items: PrismSelectItem[];
  value?: string;
  defaultValue?: string;
  onValueChange?: (value: string) => void;
  disabled?: boolean;
  size?: 'sm' | 'md' | 'lg';
  className?: string;
  'aria-label'?: string;
}

export const PrismSelect = ({
  items,
  value,
  defaultValue,
  onValueChange,
  disabled,
  size,
  className = '',
  'aria-label': ariaLabel,
}: PrismSelectProps) => {
  const active = useGloss();
  if (active) {
    return (
      <div {...controlRoot('select', true, className)}>
        <GlisseSelect
          items={items}
          value={value}
          defaultValue={defaultValue}
          onValueChange={onValueChange}
          disabled={disabled}
          size={size}
          aria-label={ariaLabel}
        />
      </div>
    );
  }

  return (
    <select
      aria-label={ariaLabel}
      className={`prism-select ${className}`.trim()}
      value={value}
      defaultValue={defaultValue}
      disabled={disabled}
      onChange={(event) => onValueChange?.(event.currentTarget.value)}
    >
      {items.map((item) => (
        <option key={item.value} value={item.value} disabled={item.disabled}>
          {item.label}
        </option>
      ))}
    </select>
  );
};

/* ------------------------------------------------------------------------- */
/* Radio group                                                                */
/* ------------------------------------------------------------------------- */

export interface PrismRadioItem {
  value: string;
  label: ReactNode;
  disabled?: boolean;
}

export interface PrismRadioGroupProps {
  items: PrismRadioItem[];
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string) => void;
  name?: string;
  disabled?: boolean;
  orientation?: 'vertical' | 'horizontal';
  className?: string;
  'aria-label'?: string;
}

export const PrismRadioGroup = ({
  items,
  value,
  defaultValue,
  onValueChange,
  name,
  disabled,
  orientation = 'vertical',
  className = '',
  'aria-label': ariaLabel = 'Options',
}: PrismRadioGroupProps) => {
  const active = useGloss();
  const [inner, setInner] = useState(defaultValue ?? null);
  const current = value !== undefined ? value : inner;
  const choose = (next: string) => {
    if (value === undefined) setInner(next);
    onValueChange?.(next);
  };

  if (active) {
    return (
      <div {...controlRoot('radio-group', true, className)}>
        <GlisseRadioGroup
          items={items}
          value={value}
          defaultValue={defaultValue}
          onValueChange={onValueChange}
          name={name}
          disabled={disabled}
          orientation={orientation}
          aria-label={ariaLabel}
        />
      </div>
    );
  }

  return (
    <div
      role="radiogroup"
      aria-label={ariaLabel}
      className={`prism-radio-group prism-radio-group--${orientation} ${className}`.trim()}
    >
      {items.map((item) => (
        <label key={item.value} className="prism-radio">
          <input
            type="radio"
            name={name}
            value={item.value}
            checked={item.value === current}
            disabled={disabled || item.disabled}
            onChange={() => choose(item.value)}
          />
          <span>{item.label}</span>
        </label>
      ))}
    </div>
  );
};

/* ------------------------------------------------------------------------- */
/* Slider                                                                     */
/* ------------------------------------------------------------------------- */

export interface PrismSliderProps {
  value?: number;
  defaultValue?: number;
  onValueChange?: (value: number) => void;
  min?: number;
  max?: number;
  step?: number;
  disabled?: boolean;
  className?: string;
  'aria-label'?: string;
}

export const PrismSlider = ({
  value,
  defaultValue = 0,
  onValueChange,
  min = 0,
  max = 100,
  step = 1,
  disabled,
  className = '',
  'aria-label': ariaLabel = 'Slider',
}: PrismSliderProps) => {
  const active = useGloss();
  const [inner, setInner] = useState(defaultValue);
  const current = value ?? inner;
  const change = (next: number) => {
    if (value === undefined) setInner(next);
    onValueChange?.(next);
  };

  if (active) {
    return (
      <div {...controlRoot('slider', true, className)}>
        <GlisseSlider
          value={value}
          defaultValue={defaultValue}
          onValueChange={onValueChange}
          min={min}
          max={max}
          step={step}
          disabled={disabled}
          aria-label={ariaLabel}
        />
      </div>
    );
  }

  return (
    <input
      type="range"
      aria-label={ariaLabel}
      className={`prism-slider ${className}`.trim()}
      value={current}
      min={min}
      max={max}
      step={step}
      disabled={disabled}
      onChange={(event) => change(Number(event.currentTarget.value))}
    />
  );
};

/* ------------------------------------------------------------------------- */
/* Stepper                                                                    */
/* ------------------------------------------------------------------------- */

export interface PrismStepperProps {
  value?: number;
  defaultValue?: number;
  onValueChange?: (value: number) => void;
  min?: number;
  max?: number;
  step?: number;
  disabled?: boolean;
  size?: 'sm' | 'md' | 'lg';
  className?: string;
  'aria-label'?: string;
}

export const PrismStepper = ({
  value,
  defaultValue = 0,
  onValueChange,
  min,
  max,
  step = 1,
  disabled,
  size,
  className = '',
  'aria-label': ariaLabel = 'Value',
}: PrismStepperProps) => {
  const active = useGloss();
  const [inner, setInner] = useState(defaultValue);
  const current = value ?? inner;
  const set = (next: number) => {
    const bounded = Math.min(max ?? Infinity, Math.max(min ?? -Infinity, next));
    if (value === undefined) setInner(bounded);
    onValueChange?.(bounded);
  };

  if (active) {
    return (
      <div {...controlRoot('stepper', true, className)}>
        <GlisseStepper
          value={value}
          defaultValue={defaultValue}
          onValueChange={onValueChange}
          min={min}
          max={max}
          step={step}
          disabled={disabled}
          size={size}
          aria-label={ariaLabel}
        />
      </div>
    );
  }

  return (
    <div className={`prism-stepper ${className}`.trim()} role="group" aria-label={ariaLabel}>
      <button type="button" disabled={disabled || (min !== undefined && current <= min)} onClick={() => set(current - step)} aria-label="Decrease">
        −
      </button>
      <span className="prism-stepper-value">{current}</span>
      <button type="button" disabled={disabled || (max !== undefined && current >= max)} onClick={() => set(current + step)} aria-label="Increase">
        +
      </button>
    </div>
  );
};

/* ------------------------------------------------------------------------- */
/* Input / SearchField                                                        */
/* ------------------------------------------------------------------------- */

export interface PrismInputProps {
  value?: string;
  defaultValue?: string;
  onValueChange?: (value: string) => void;
  placeholder?: string;
  disabled?: boolean;
  size?: 'sm' | 'md' | 'lg';
  className?: string;
  'aria-label'?: string;
}

export const PrismInput = ({
  value,
  defaultValue,
  onValueChange,
  placeholder,
  disabled,
  size,
  className = '',
  'aria-label': ariaLabel,
}: PrismInputProps) => {
  const active = useGloss();
  if (active) {
    return (
      <div {...controlRoot('input', true, className)}>
        <GlisseInput
          value={value}
          defaultValue={defaultValue}
          onValueChange={onValueChange}
          placeholder={placeholder}
          disabled={disabled}
          size={size}
          aria-label={ariaLabel}
        />
      </div>
    );
  }

  return (
    <input
      type="text"
      aria-label={ariaLabel}
      className={`prism-input ${className}`.trim()}
      value={value}
      defaultValue={defaultValue}
      placeholder={placeholder}
      disabled={disabled}
      onChange={(event) => onValueChange?.(event.currentTarget.value)}
    />
  );
};

export interface PrismSearchFieldProps extends Omit<PrismInputProps, 'placeholder'> {
  placeholder?: string;
}

export const PrismSearchField = ({
  placeholder = 'Search',
  ...rest
}: PrismSearchFieldProps) => {
  const active = useGloss();
  if (active) {
    return (
      <div {...controlRoot('search-field', true, rest.className)}>
        <GlisseSearchField
          value={rest.value}
          defaultValue={rest.defaultValue}
          onValueChange={rest.onValueChange}
          placeholder={placeholder}
          disabled={rest.disabled}
          size={rest.size}
          aria-label={rest['aria-label']}
        />
      </div>
    );
  }

  return (
    <input
      type="search"
      aria-label={rest['aria-label']}
      className={`prism-search-field ${rest.className ?? ''}`.trim()}
      value={rest.value}
      defaultValue={rest.defaultValue}
      placeholder={placeholder}
      disabled={rest.disabled}
      onChange={(event) => rest.onValueChange?.(event.currentTarget.value)}
    />
  );
};

/* ------------------------------------------------------------------------- */
/* Menu                                                                       */
/* ------------------------------------------------------------------------- */

export interface PrismMenuProps {
  items: MenuEntry[];
  'aria-label': string;
  align?: 'start' | 'end';
  className?: string;
}

const isSeparator = (entry: MenuEntry): entry is 'separator' => entry === 'separator';

export const PrismMenu = ({ items, 'aria-label': ariaLabel, align = 'end', className = '' }: PrismMenuProps) => {
  const active = useGloss();
  const [open, setOpen] = useState(false);
  const menuId = useId();

  if (active) {
    return (
      <div {...controlRoot('menu', true, className)}>
        <GlisseMenu items={items} aria-label={ariaLabel} align={align} />
      </div>
    );
  }

  return (
    <div className={`prism-menu ${className}`.trim()}>
      <button
        type="button"
        className="prism-menu-trigger"
        aria-label={ariaLabel}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={menuId}
        onClick={() => setOpen((next) => !next)}
      >
        ⋯
      </button>
      {open ? (
        <div id={menuId} role="menu" aria-label={ariaLabel} className="prism-menu-list">
          {items.map((entry, index) =>
            isSeparator(entry) ? (
              <div key={`sep-${index}`} className="prism-menu-separator" role="separator" />
            ) : (
              <button
                key={`${String(entry.label)}-${index}`}
                type="button"
                role="menuitem"
                disabled={entry.disabled}
                className={entry.destructive ? 'prism-menu-item is-destructive' : 'prism-menu-item'}
                onClick={() => {
                  entry.onSelect?.();
                  setOpen(false);
                }}
              >
                {entry.icon}
                <span>{entry.label}</span>
              </button>
            ),
          )}
        </div>
      ) : null}
    </div>
  );
};

/* ------------------------------------------------------------------------- */
/* Modal                                                                      */
/* ------------------------------------------------------------------------- */

export interface PrismModalProps {
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  title?: ReactNode;
  children?: ReactNode;
  footer?: ReactNode;
  className?: string;
  dismissible?: boolean;
}

export const PrismModal = ({
  open,
  defaultOpen = false,
  onOpenChange,
  title,
  children,
  footer,
  className = '',
  dismissible = true,
}: PrismModalProps) => {
  const active = useGloss();
  const [inner, setInner] = useState(defaultOpen);
  const shown = open ?? inner;
  const set = (next: boolean) => {
    if (open === undefined) setInner(next);
    onOpenChange?.(next);
  };

  useEffect(() => {
    if (!shown || !dismissible) return undefined;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') set(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  if (active) {
    return (
      <div {...controlRoot('modal', true, className)}>
        <GlisseModal
          open={open}
          defaultOpen={defaultOpen}
          onOpenChange={onOpenChange}
          title={title}
          footer={footer}
          dismissible={dismissible}
        >
          {children}
        </GlisseModal>
      </div>
    );
  }

  if (!shown) return null;
  return (
    <div className={`dialog-root prism-modal ${className}`.trim()} role="presentation" onClick={() => dismissible && set(false)}>
      <div className="dialog-panel prism-modal-panel" role="dialog" aria-modal="true" aria-label={typeof title === 'string' ? title : 'Dialog'} onClick={(event) => event.stopPropagation()}>
        {title ? <h2 className="prism-modal-title">{title}</h2> : null}
        <div className="prism-modal-body">{children}</div>
        {footer ? <div className="prism-modal-footer">{footer}</div> : null}
      </div>
    </div>
  );
};

/* ------------------------------------------------------------------------- */
/* Toolbar                                                                    */
/* ------------------------------------------------------------------------- */

export interface PrismToolbarProps {
  items: ToolbarEntry[];
  className?: string;
  'aria-label'?: string;
}

const toolbarButton = (item: Extract<ToolbarEntry, unknown[]>[number], index: number) => {
  if (typeof item === 'string') return null;
  if (item.href) {
    return (
      <a
        key={`${item.label}-${index}`}
        href={item.href}
        target={item.target}
        className={item.pressed ? 'prism-toolbar-item is-pressed' : 'prism-toolbar-item'}
      >
        {item.icon}
        <span>{item.label}</span>
      </a>
    );
  }
  return (
    <button
      key={`${item.label}-${index}`}
      type="button"
      className={item.pressed ? 'prism-toolbar-item is-pressed' : 'prism-toolbar-item'}
      aria-pressed={item.pressed}
      disabled={item.disabled}
      onClick={item.onSelect}
    >
      {item.icon}
      <span>{item.label}</span>
    </button>
  );
};

export const PrismToolbar = ({ items, className = '', 'aria-label': ariaLabel = 'Toolbar' }: PrismToolbarProps) => {
  const active = useGloss();
  if (active) {
    return (
      <div {...controlRoot('toolbar', true, className)}>
        <GlisseToolbar items={items} aria-label={ariaLabel} />
      </div>
    );
  }

  return (
    <div role="toolbar" aria-label={ariaLabel} className={`prism-toolbar ${className}`.trim()}>
      {items.map((entry, index) =>
        entry === 'spacer' ? (
          <span key={`spacer-${index}`} className="prism-toolbar-spacer" />
        ) : Array.isArray(entry) ? (
          <div key={`group-${index}`} className="prism-toolbar-group">
            {entry.map((item, itemIndex) => toolbarButton(item, itemIndex))}
          </div>
        ) : (
          <div key={`node-${index}`} className="prism-toolbar-node">
            {entry as ReactNode}
          </div>
        ),
      )}
    </div>
  );
};

/* ------------------------------------------------------------------------- */
/* Progress / Spinner                                                         */
/* ------------------------------------------------------------------------- */

export interface PrismProgressProps extends Omit<HTMLAttributes<HTMLDivElement>, 'children'> {
  value?: number;
  max?: number;
}

export const PrismProgress = ({ value, max = 100, className = '', ...rest }: PrismProgressProps) => {
  const active = useGloss();
  if (active) {
    return (
      <div {...controlRoot('progress', true, className)}>
        <GlisseProgress value={value} max={max} {...rest} />
      </div>
    );
  }

  return (
    <div
      {...rest}
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={max}
      aria-valuenow={value}
      className={`prism-progress ${className}`.trim()}
    >
      <span style={{ width: value === undefined ? '40%' : `${Math.min(100, Math.max(0, (value / max) * 100))}%` }} />
    </div>
  );
};

export interface PrismSpinnerProps {
  size?: 'sm' | 'md' | 'lg';
  className?: string;
}

export const PrismSpinner = ({ size, className = '' }: PrismSpinnerProps) => {
  const active = useGloss();
  if (active) {
    return (
      <div {...controlRoot('spinner', true, className)}>
        <GlisseSpinner size={size} />
      </div>
    );
  }

  return <span className={`prism-spinner prism-spinner--${size ?? 'md'} ${className}`.trim()} role="status" aria-label="Loading" />;
};

/* ------------------------------------------------------------------------- */
/* Glass                                                                      */
/* ------------------------------------------------------------------------- */

export interface PrismGlassProps extends HTMLAttributes<HTMLDivElement> {
  variant?: 'regular' | 'clear';
  interactive?: boolean;
  tint?: string;
}

export const PrismGlass = ({
  variant,
  interactive,
  tint,
  className = '',
  children,
  ...rest
}: PrismGlassProps) => {
  const active = useGloss();
  if (active) {
    return (
      <div {...controlRoot('glass', true, className)}>
        <GlisseGlass
          variant={variant}
          interactive={interactive}
          tint={tint}
          data-glisse-surface=""
          {...rest}
        >
          {children}
        </GlisseGlass>
      </div>
    );
  }

  return (
    <div
      {...rest}
      data-glisse-surface=""
      className={`liquid-gloss-surface prism-glass ${className}`.trim()}
    >
      {children}
    </div>
  );
};
