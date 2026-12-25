import { AIRoutingSettings } from './AIRoutingSettings';
import { ProviderOnboarding } from './ProviderOnboarding';
import { WebSearchMcpSettings } from './WebSearchMcpSettings';
import { appController } from '../services/appController';
import { MIN_LIQUID_GLASS_OPACITY } from '../defaultSettings';
import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  hexToHsl,
  hexToHsv,
  hexToRgb,
  hslToHex,
  hsvToHex,
  rgbToHex,
} from '../utils/accentColor';
import {
  X,
  FolderOpen,
  Terminal,
  Cpu,
  Save,
  Wrench,
  Loader2,
  CheckCircle2,
  Palette,
  Link2,
  SlidersHorizontal,
  Settings2,
  Gauge,
  RotateCw,
  Download,
} from './icons';
import { AppSettings, SettingsApplyError, tauriAPI } from '../types';
import { APP_VERSION } from '../version';
import {
  checkForAppUpdate,
  downloadAndInstallAppUpdate,
  updateNotes,
  type UpdateStatus,
} from '../services/updater';
import {
  API_PROVIDERS,
  describeKeyFormat,
  extractTokenValue,
  getApiProvider,
  injectTokenValue,
  isValidKeyForProvider,
} from '../services/apiProviders';
import { APP_ICON_GROUPS, getAppIcon } from '../services/appIcon';
import { createErrorDetails } from '../utils/errors';
import { useDialogFocus } from '../utils/useDialogFocus';
import {
  GlisseTheme,
  PrismButton,
  PrismInput,
  PrismSegmented,
  PrismSelect,
  PrismSlider,
  PrismSwitch,
} from './glisse';
import './SettingsControls.css';

/** Gloss is active when the saved/draft archetype or the document says so. */
const isGlossTheme = (themeStyle?: string) =>
  themeStyle === 'gloss' ||
  (typeof document !== 'undefined' && document.documentElement.classList.contains('theme-gloss'));

const isLightMode = (themeMode?: string) =>
  themeMode === 'light' ||
  (typeof document !== 'undefined' && document.documentElement.classList.contains('mode-light'));

interface SettingsPageProps {
  isOpen: boolean;
  onClose: () => void;
  settings: AppSettings;
  onSave: (settings: AppSettings) => Promise<AppSettings>;
  /** Section to land on when the page opens (defaults to 'general'). */
  initialSection?: SectionId;
}

export type SectionId = 'general' | 'ai' | 'appearance' | 'editor' | 'linking' | 'system';

/** Preset swatches for the appearance accent-color picker. */
const ACCENT_PRESETS = [
  '#38BDF8', // sky
  '#FB923C', // orange
  '#F87171', // red
  '#FB7185', // rose
  '#A78BFA', // violet
  '#818CF8', // indigo
  '#2DD4BF', // teal
  '#34D399', // emerald
  '#A3E635', // lime
];

const SECTIONS: { id: SectionId; label: string; icon: React.ElementType }[] = [
  { id: 'general', label: 'Vault & Ingestion', icon: FolderOpen },
  { id: 'ai', label: 'AI assistant', icon: Cpu },
  { id: 'appearance', label: 'Appearance', icon: Palette },
  { id: 'editor', label: 'Editor', icon: Gauge },
  { id: 'linking', label: 'Linking & Search', icon: Link2 },
  { id: 'system', label: 'System', icon: Settings2 },
];

/* ------------------------------------------------------------------ */
/* Small building blocks (kept local — only used by this page)         */
/* ------------------------------------------------------------------ */

const SectionTitle: React.FC<{ children: React.ReactNode; hint?: string }> = ({ children, hint }) => (
  <div className="mb-5">
    <h3 className="ui-heading text-sm font-semibold text-slate-100">{children}</h3>
    {hint && <p className="text-xs text-slate-500 mt-1 leading-relaxed">{hint}</p>}
  </div>
);

const Field: React.FC<{ label: string; hint?: string; children: React.ReactNode }> = ({
  label,
  hint,
  children,
}) => (
  <div className="py-3.5 border-b border-slate-800/60 last:border-b-0">
    <div className="settings-field-row flex items-center justify-between gap-4">
      <div className="min-w-0">
        <div className="text-[13px] font-medium text-slate-300">{label}</div>
        {hint && <div className="text-xs text-slate-500 mt-0.5 leading-relaxed">{hint}</div>}
      </div>
      <div className="shrink-0 min-w-0 max-w-full">{children}</div>
    </div>
  </div>
);

/**
 * Fully custom accent-color picker (no native `<input type="color">`, which
 * would open the OS/WebView2 picker). Renders a saturation/value field, a
 * hue slider and a hex input inside a popover.
 */
type ColorFormat = 'hex' | 'rgb' | 'hsl';

/**
 * Circular color wheel: hue around the ring, saturation toward the center
 * (white core). Drag to pick a hue + saturation; value/lightness is held by
 * the caller so it can adjust it separately (L slider in HSL mode).
 */
const ColorWheel: React.FC<{
  h: number;
  s: number;
  onChange: (h: number, s: number) => void;
  size?: number;
  /** 'hsv' renders the classic full-bright wheel; 'hsl' renders at the
   *  current lightness so the wheel gets duller/brighter with the L slider. */
  variant?: 'hsv' | 'hsl';
  /** Current lightness (0-100) used when variant === 'hsl'. */
  lightness?: number;
}> = ({ h, s, onChange, size = 176, variant = 'hsv', lightness = 50 }) => {
  const ref = useRef<HTMLDivElement | null>(null);
  const markerSize = 16;

  // Keep the whole marker inside the circle: its center can travel at most
  // to (radius - half the marker), in percentage of the wheel width.
  const maxRadiusPct = 50 - (markerSize / 2 / (size / 2)) * 50;

  // Wheel colors: at radius r the shown color is exactly hsl(h, r, L) — a
  // linear grey(L) → pure-hue(L) blend — matching what picking at r yields.
  const l = Math.min(100, Math.max(0, lightness));
  const wheelBackground =
    variant === 'hsl'
      ? `radial-gradient(closest-side, hsl(0 0% ${l}%), rgba(255,255,255,0) 100%), conic-gradient(from 0deg, hsl(0 100% ${l}%), hsl(60 100% ${l}%), hsl(120 100% ${l}%), hsl(180 100% ${l}%), hsl(240 100% ${l}%), hsl(300 100% ${l}%), hsl(360 100% ${l}%))`
      : 'radial-gradient(closest-side, #fff 0%, rgba(255,255,255,0) 100%), conic-gradient(from 0deg, #f00, #ff0, #0f0, #0ff, #00f, #f0f, #f00)';

  const updateFromPointer = (e: React.PointerEvent) => {
    const el = ref.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const cx = rect.left + rect.width / 2;
    const cy = rect.top + rect.height / 2;
    const dx = e.clientX - cx;
    const dy = e.clientY - cy;
    const radius = Math.min(1, Math.hypot(dx, dy) / (rect.width / 2));
    // atan2 gives 0° at 3 o'clock, clockwise positive (screen y is down);
    // +90° shifts so hue 0 (red) sits at 12 o'clock.
    const deg = (Math.atan2(dy, dx) * 180) / Math.PI + 90;
    onChange(((deg % 360) + 360) % 360, radius);
  };

  // Marker position for the current hue/saturation, clamped inside the ring.
  const angleRad = ((h - 90) * Math.PI) / 180;
  const mx = 50 + Math.cos(angleRad) * s * maxRadiusPct;
  const my = 50 + Math.sin(angleRad) * s * maxRadiusPct;

  return (
    <div
      ref={ref}
      className="relative mx-auto cursor-crosshair touch-none rounded-full"
      style={{
        width: size,
        height: size,
        // Accurate wheel: red at 12 o'clock (hue 0 = top, matching the marker
        // mapping), and a LINEAR overlay so color at radius r = s exactly.
        background: wheelBackground,
        boxShadow: 'inset 0 0 0 1px rgba(255,255,255,0.12)',
      }}
      onPointerDown={(e) => {
        (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
        updateFromPointer(e);
      }}
      onPointerMove={(e) => {
        if (e.buttons === 1) updateFromPointer(e);
      }}
    >
      <div
        className="absolute w-4 h-4 rounded-full border-2 border-white pointer-events-none"
        style={{
          left: `${mx}%`,
          top: `${my}%`,
          transform: 'translate(-50%, -50%)',
          boxShadow: '0 0 0 1px rgba(0,0,0,0.5)',
        }}
      />
    </div>
  );
};

/** A single channel input (R/G/B or H/S/L) with clamping + caret-safe editing. */
const ChannelField: React.FC<{
  label: string;
  value: number;
  min: number;
  max: number;
  onChange: (v: number) => void;
}> = ({ label, value, min, max, onChange }) => {
  const [text, setText] = useState(String(value));
  const [focused, setFocused] = useState(false);

  // Sync from the actual color only when not editing, so the caret never jumps.
  useEffect(() => {
    if (!focused) setText(String(value));
  }, [value, focused]);

  const clamp = (n: number) => Math.min(max, Math.max(min, Math.round(n)));

  return (
    <div className="flex flex-col items-center gap-1">
      <span className="text-xs uppercase text-slate-500 font-semibold">{label}</span>
      <input
        value={text}
        onFocus={() => setFocused(true)}
        onChange={(e) => {
          const t = e.target.value;
          setText(t);
          const n = Number(t);
          if (Number.isFinite(n) && n >= min && n <= max) onChange(clamp(n));
        }}
        onBlur={() => {
          setFocused(false);
          const n = Number(text);
          setText(String(Number.isFinite(n) ? clamp(n) : value));
          if (Number.isFinite(n)) onChange(clamp(n));
        }}
        onKeyDown={(e) => {
          if (e.key === 'Enter') (e.target as HTMLInputElement).blur();
        }}
        inputMode="numeric"
        spellCheck={false}
        className="w-11 bg-slate-950 border border-slate-800 rounded px-1 py-1 text-center text-xs font-mono text-slate-200 focus:outline-none focus:border-brand-500 tabular-nums"
      />
    </div>
  );
};

/**
 * Fully custom accent-color picker (no native `<input type="color">`, which
 * would open the OS/WebView2 picker). Each format gets its own surface and
 * inputs: HEX gets the saturation/value field + hue slider, RGB and HSL get
 * a large circular color wheel plus per-channel inputs.
 */
const AccentPicker: React.FC<{ value: string; onChange: (hex: string) => void }> = ({
  value,
  onChange,
}) => {
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<ColorFormat>('hex');
  const [hexText, setHexText] = useState(value);
  const [hexFocused, setHexFocused] = useState(false);
  const areaRef = useRef<HTMLDivElement | null>(null);

  const hsv = useMemo(() => hexToHsv(value), [value]);
  const rgb = useMemo(() => hexToRgb(value), [value]);
  const hsl = useMemo(() => hexToHsl(value), [value]);

  // Sync the hex text input with the actual color (preset clicks, drags) —
  // but never while it's focused, or the caret would jump around.
  useEffect(() => {
    if (open && !hexFocused) setHexText(value.toLowerCase());
  }, [open, hexFocused, mode, value]);

  const updateFromPointer = (e: React.PointerEvent) => {
    const el = areaRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const x = Math.min(1, Math.max(0, (e.clientX - rect.left) / rect.width));
    const y = Math.min(1, Math.max(0, (e.clientY - rect.top) / rect.height));
    onChange(hsvToHex(hsv.h, x, 1 - y));
  };

  return (
    <div className="relative">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        className="flex items-center gap-2 border border-slate-800 bg-slate-950 hover:border-slate-600 rounded px-2 py-1.5 transition-colors cursor-pointer"
        title="Custom color"
      >
        <span
          className="w-5 h-5 rounded-full border border-black/40 shrink-0"
          style={{ backgroundColor: value }}
        />
        <span className="text-xs text-slate-400 font-mono">{value}</span>
      </button>

      {open && (
        <>
          {/* Click-away backdrop */}
          <div className="fixed inset-0 z-40" onClick={() => setOpen(false)} />
          <div className="settings-palette-popover gloss-dropdown-surface absolute right-0 bottom-full mb-2 z-50 w-72 max-w-[calc(100vw-2rem)] p-3 space-y-3">
            {/* Format tabs */}
            <div className="flex items-center justify-between">
              <span className="text-xs uppercase text-slate-500 font-semibold">Format</span>
              <div className="flex bg-[var(--color-surface)] border border-[var(--color-border)] rounded p-0.5">
                {(['hex', 'rgb', 'hsl'] as ColorFormat[]).map((f) => (
                  <button
                    key={f}
                    type="button"
                    onMouseDown={(e) => e.preventDefault()}
                    onClick={() => setMode(f)}
                    className={`px-2 py-0.5 text-xs uppercase rounded transition-colors ${
                      mode === f
                        ? 'bg-brand-500 text-[color:var(--color-brand-contrast)] font-semibold'
                        : 'text-slate-400 hover:text-slate-200'
                    }`}
                  >
                    {f}
                  </button>
                ))}
              </div>
            </div>

            {/* HEX: saturation/value field + hue slider */}
            {mode === 'hex' && (
              <>
                <div
                  ref={areaRef}
                  className="relative h-36 w-full cursor-crosshair touch-none"
                  style={{
                    background: `linear-gradient(to top, #000, rgba(0,0,0,0)), linear-gradient(to right, #fff, hsl(${hsv.h}, 100%, 50%))`,
                  }}
                  onPointerDown={(e) => {
                    (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
                    updateFromPointer(e);
                  }}
                  onPointerMove={(e) => {
                    if (e.buttons === 1) updateFromPointer(e);
                  }}
                >
                  <div
                    className="absolute w-3.5 h-3.5 rounded-full border-2 border-white pointer-events-none"
                    style={{
                      left: `${hsv.s * 100}%`,
                      top: `${(1 - hsv.v) * 100}%`,
                      transform: 'translate(-50%, -50%)',
                      boxShadow: '0 0 0 1px rgba(0,0,0,0.4)',
                    }}
                  />
                </div>
                <PrismSlider
                  value={hsv.h}
                  min={0}
                  max={360}
                  step={1}
                  onValueChange={(next) => onChange(hsvToHex(next, hsv.s, hsv.v))}
                  aria-label="Hue"
                  className="hue-slider color-gradient-slider"
                  gradient
                  trackBackground="linear-gradient(to right, #f00 0%, #ff0 17%, #0f0 33%, #0ff 50%, #00f 67%, #f0f 83%, #f00 100%)"
                />
              </>
            )}

            {/* RGB: massive circular color pool */}
            {mode === 'rgb' && (
              <ColorWheel
                h={hsv.h}
                s={hsv.s}
                variant="hsv"
                onChange={(h, s) => onChange(hsvToHex(h, s, hsv.v))}
              />
            )}

            {/* HSL: massive circular color pool + lightness slider */}
            {mode === 'hsl' && (
              <>
                <ColorWheel
                  h={hsl.h}
                  s={hsl.s}
                  variant="hsl"
                  lightness={hsl.l}
                  onChange={(h, s) => onChange(hslToHex(h, s, hsl.l))}
                />
                <div className="flex items-center gap-2">
                  <span className="text-xs uppercase text-slate-500 font-semibold w-8">L</span>
                  <PrismSlider
                    value={Math.round(hsl.l)}
                    min={0}
                    max={100}
                    step={1}
                    onValueChange={(next) => onChange(hslToHex(hsl.h, hsl.s, next))}
                    aria-label="Lightness"
                    className="color-gradient-slider flex-1"
                    gradient
                    trackBackground={`linear-gradient(to right, #000, hsl(${hsl.h} ${hsl.s}% 50%), #fff)`}
                  />
                  <span className="text-xs text-slate-400 font-mono tabular-nums w-8 text-right">
                    {Math.round(hsl.l)}%
                  </span>
                </div>
              </>
            )}

            {/* Value row: swatch + mode-specific inputs */}
            <div className="flex items-center gap-2">
              <span
                className="w-7 h-7 rounded border border-slate-800 shrink-0"
                style={{ backgroundColor: value }}
              />
              {mode === 'hex' ? (
                <input
                  value={hexText}
                  onFocus={() => setHexFocused(true)}
                  onChange={(e) => {
                    const v = e.target.value;
                    setHexText(v);
                    if (/^#[0-9a-f]{6}$/i.test(v)) onChange(v);
                  }}
                  onBlur={() => {
                    setHexFocused(false);
                    setHexText(value.toLowerCase());
                  }}
                  spellCheck={false}
                  className="flex-1 min-w-0 bg-slate-950 border border-slate-800 rounded px-2 py-1.5 text-xs font-mono text-slate-200 focus:outline-none focus:border-brand-500"
                />
              ) : mode === 'rgb' ? (
                <div className="flex flex-1 gap-2 justify-center">
                  <ChannelField
                    label="R"
                    value={rgb.r}
                    min={0}
                    max={255}
                    onChange={(r) => onChange(rgbToHex(r, rgb.g, rgb.b))}
                  />
                  <ChannelField
                    label="G"
                    value={rgb.g}
                    min={0}
                    max={255}
                    onChange={(g) => onChange(rgbToHex(rgb.r, g, rgb.b))}
                  />
                  <ChannelField
                    label="B"
                    value={rgb.b}
                    min={0}
                    max={255}
                    onChange={(b) => onChange(rgbToHex(rgb.r, rgb.g, b))}
                  />
                </div>
              ) : (
                <div className="flex flex-1 gap-2 justify-center">
                  <ChannelField
                    label="H"
                    value={Math.round(hsl.h)}
                    min={0}
                    max={360}
                    onChange={(h) => onChange(hslToHex(h, hsl.s, hsl.l))}
                  />
                  <ChannelField
                    label="S"
                    value={Math.round(hsl.s)}
                    min={0}
                    max={100}
                    onChange={(s) => onChange(hslToHex(hsl.h, s, hsl.l))}
                  />
                  <ChannelField
                    label="L"
                    value={Math.round(hsl.l)}
                    min={0}
                    max={100}
                    onChange={(l) => onChange(hslToHex(hsl.h, hsl.s, l))}
                  />
                </div>
              )}
            </div>
          </div>
        </>
      )}
    </div>
  );
};

/** Preset swatches + custom picker — used for every color setting. */
const AccentColorControl: React.FC<{ value: string; onChange: (hex: string) => void }> = ({
  value,
  onChange,
}) => (
  <div className="flex items-center gap-2 flex-wrap">
    {ACCENT_PRESETS.map((c) => {
      const isActive = value.toLowerCase() === c.toLowerCase();
      return (
        <button
          key={c}
          type="button"
          onClick={() => onChange(c)}
          className={`w-7 h-7 rounded-full border-2 transition-transform cursor-pointer ${
            isActive ? 'border-white scale-110' : 'border-transparent hover:scale-110'
          }`}
          style={{ backgroundColor: c }}
          title={c}
        />
      );
    })}
    <AccentPicker value={value} onChange={onChange} />
  </div>
);

const Toggle: React.FC<{
  checked: boolean;
  onChange: (v: boolean) => void;
  disabled?: boolean;
  /** Theme style: 'industrial' = square, 'gloss' = squish switch */
  themeStyle?: 'industrial' | 'gloss';
  /** Accessible name — the visible Field label lives outside the control. */
  ariaLabel?: string;
}> = ({ checked, onChange, disabled, themeStyle = 'industrial', ariaLabel }) => {
  if (isGlossTheme(themeStyle)) {
    return (
      <PrismSwitch
        checked={checked}
        onCheckedChange={onChange}
        disabled={disabled}
        aria-label={ariaLabel ?? 'Toggle'}
      />
    );
  }
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`switch-track relative inline-flex h-7 w-12 shrink-0 items-center border p-0.5 transition-colors ${
        checked ? 'bg-brand-500 border-brand-500' : 'bg-zinc-900 border-zinc-700'
      } ${disabled ? 'opacity-50 cursor-not-allowed' : 'cursor-pointer'}`}
    >
      <span className="switch-thumb inline-block h-6 w-6 shrink-0 bg-white transition-transform" />
    </button>
  );
};

const NumberField: React.FC<{
  value: number;
  onChange: (v: number) => void;
  min?: number;
  max?: number;
  step?: number;
  suffix?: string;
  label?: string;
}> = ({ value, onChange, min, max, step = 1, suffix, label }) => (
  <div className="flex items-center gap-1.5">
    <input
      type="number"
      aria-label={label}
      value={Number.isFinite(value) ? value : 0}
      min={min}
      max={max}
      step={step}
      onChange={(e) => {
        const n = Number(e.target.value);
        if (Number.isFinite(n)) onChange(n);
      }}
      className="w-24 bg-slate-950 border border-slate-800 rounded-lg px-2.5 py-1.5 text-sm text-slate-200 focus:outline-none focus:border-brand-500 tabular-nums"
    />
    {suffix && <span className="text-xs text-slate-500">{suffix}</span>}
  </div>
);

const RangeField: React.FC<{
  label: string;
  value: number;
  onChange: (v: number) => void;
  min: number;
  max: number;
  step: number;
  format?: (v: number) => string;
  disabled?: boolean;
  /** Gloss swaps the native range for the branched wake slider. */
  themeStyle?: 'industrial' | 'gloss';
}> = ({ label, value, onChange, min, max, step, format, disabled, themeStyle = 'industrial' }) => {
  // Clicking the readout turns it into a text input (max two decimals);
  // Enter/blur commits clamped to [min, max], Esc cancels.
  const [editing, setEditing] = useState(false);
  const [editText, setEditText] = useState('');

  const display = format ? format(value) : String(value);

  const startEdit = () => {
    setEditText(display);
    setEditing(true);
  };
  const commitEdit = () => {
    setEditing(false);
    const n = parseFloat(editText.replace(',', '.'));
    if (!Number.isFinite(n)) return;
    const clamped = Math.min(max, Math.max(min, n));
    onChange(Number(clamped.toFixed(2)));
  };

  return (
    <div className={`flex items-center gap-3 ${disabled ? 'opacity-50' : ''}`}>
      {isGlossTheme(themeStyle) ? (
        <div className="settings-slider-row w-full max-w-48 min-w-0">
          <PrismSlider
            value={value}
            min={min}
            max={max}
            step={step}
            onValueChange={onChange}
            disabled={disabled}
            aria-label={label}
            className="settings-slider"
          />
        </div>
      ) : (
        <input
          type="range"
          value={value}
          min={min}
          max={max}
          step={step}
          onChange={(e) => onChange(Number(e.target.value))}
          className="w-40 accent-brand-500 slider-range"
          aria-label={label}
          disabled={disabled}
          style={{
            background: `linear-gradient(to right, var(--color-brand-500) ${((value - min) / (max - min)) * 100}%, var(--range-track-bg) ${((value - min) / (max - min)) * 100}%)`,
          }}
        />
      )}
      {editing ? (
        <input
          autoFocus
          type="text"
          inputMode="decimal"
          value={editText}
          onChange={(e) => setEditText(e.target.value)}
          onBlur={commitEdit}
          onKeyDown={(e) => {
            if (e.key === 'Enter') commitEdit();
            if (e.key === 'Escape') setEditing(false);
          }}
          onFocus={(e) => e.target.select()}
          className="w-14 bg-[var(--color-surface)] border border-[var(--color-brand-500,#38BDF8)] rounded px-1.5 py-0.5 text-xs text-[var(--color-text-hi)] focus:outline-none tabular-nums text-right font-semibold"
        />
      ) : (
        <button
          type="button"
          onClick={startEdit}
          disabled={disabled}
          title="Click to type a value"
          className="w-14 text-right text-xs text-[var(--color-text-body)] font-semibold hover:text-[var(--color-brand-500,#38BDF8)] tabular-nums cursor-text transition-colors disabled:cursor-not-allowed"
        >
          {display}
        </button>
      )}
    </div>
  );
};

const Segmented: React.FC<{
  options: { value: string; label: string }[];
  value: string;
  onChange: (v: string) => void;
  /** Theme style: 'industrial' = square blocks, 'gloss' = jelly chips */
  themeStyle?: 'industrial' | 'gloss';
  /** Accessible name for the radio group. */
  ariaLabel?: string;
}> = ({ options, value, onChange, themeStyle = 'industrial', ariaLabel }) => {
  if (isGlossTheme(themeStyle)) {
    const tabWidth =
      options.length >= 5 ? '92px' : options.length === 2 ? '104px' : '76px';
    return (
      <PrismSegmented
        items={options}
        value={value}
        onValueChange={onChange}
        size="sm"
        aria-label={ariaLabel}
        className={`settings-segmented settings-segmented--${options.length}`}
        style={{ '--lg-tab-width': tabWidth } as React.CSSProperties}
      />
    );
  }
  return (
    <div
      role="group"
      aria-label={ariaLabel}
      className="settings-segmented flex items-center bg-[var(--color-surface)] border border-[var(--color-border)] p-0.5"
    >
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          onClick={() => onChange(o.value)}
          className={`px-3 py-1.5 text-xs transition-colors ${
            value === o.value
              ? 'bg-brand-500 text-[color:var(--color-brand-contrast)] font-semibold'
              : 'text-slate-400 hover:text-slate-200'
          }`}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
};

const TextField: React.FC<{
  value: string;
  onChange: (v: string) => void;
  placeholder?: string;
  type?: string;
  mono?: boolean;
  maxLength?: number;
  disabled?: boolean;
  className?: string;
  ariaLabel?: string;
  themeStyle?: 'industrial' | 'glass' | 'gloss';
}> = ({
  value,
  onChange,
  placeholder,
  type = 'text',
  mono,
  maxLength,
  disabled,
  className,
  ariaLabel,
  themeStyle,
}) => {
  if (isGlossTheme(themeStyle) && type === 'text') {
    return (
      <PrismInput
        value={value}
        onValueChange={(next) => onChange(maxLength ? next.slice(0, maxLength) : next)}
        placeholder={placeholder}
        disabled={disabled}
        aria-label={ariaLabel}
        className={className}
      />
    );
  }
  return (
    <input
      type={type}
      aria-label={ariaLabel}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      placeholder={placeholder}
      maxLength={maxLength}
      disabled={disabled}
      className={`bg-slate-950 border border-slate-800 rounded-lg px-3 py-2 text-sm text-slate-200 focus:outline-none focus:border-brand-500 ${
        mono ? 'font-mono' : ''
      } ${disabled ? 'opacity-50 cursor-not-allowed' : ''} ${className ?? 'w-full'}`}
    />
  );
};

const SelectField: React.FC<{
  value: string;
  onChange: (v: string) => void;
  options: { value: string; label: string }[];
  ariaLabel?: string;
  disabled?: boolean;
  className?: string;
  themeStyle?: 'industrial' | 'glass' | 'gloss';
}> = ({ value, onChange, options, ariaLabel, disabled, className, themeStyle }) => {
  if (isGlossTheme(themeStyle)) {
    return (
      <PrismSelect
        items={options}
        value={value}
        onValueChange={onChange}
        disabled={disabled}
        aria-label={ariaLabel}
        className={className}
      />
    );
  }
  return (
    <select
      aria-label={ariaLabel}
      value={value}
      disabled={disabled}
      onChange={(event) => onChange(event.currentTarget.value)}
      className={
        className ??
        'bg-slate-950 border border-slate-800 rounded-lg px-2.5 py-1.5 text-xs text-slate-200 focus:outline-none focus:border-brand-500'
      }
    >
      {options.map((option) => (
        <option key={option.value} value={option.value}>
          {option.label}
        </option>
      ))}
    </select>
  );
};

const ActionButton: React.FC<{
  children: React.ReactNode;
  onClick?: () => void;
  disabled?: boolean;
  title?: string;
  type?: 'button' | 'submit';
  variant?: 'glass' | 'filled' | 'destructive';
  themeStyle?: 'industrial' | 'glass' | 'gloss';
  className?: string;
  ariaLabel?: string;
}> = ({
  children,
  onClick,
  disabled,
  title,
  type = 'button',
  variant = 'glass',
  themeStyle,
  className = '',
  ariaLabel,
}) => {
  if (isGlossTheme(themeStyle)) {
    return (
      <PrismButton
        variant={variant}
        onClick={onClick}
        disabled={disabled}
        title={title}
        type={type}
        aria-label={ariaLabel}
        className={className}
      >
        {children}
      </PrismButton>
    );
  }
  return (
    <button
      type={type}
      onClick={onClick}
      disabled={disabled}
      title={title}
      aria-label={ariaLabel}
      className={className}
    >
      {children}
    </button>
  );
};

/* ------------------------------------------------------------------ */
/* Settings page                                                       */
/* ------------------------------------------------------------------ */

export const SettingsPage: React.FC<SettingsPageProps> = ({
  isOpen,
  onClose,
  settings,
  onSave,
  initialSection = 'general',
}) => {
  const [section, setSection] = useState<SectionId>('general');
  const [draft, setDraft] = useState<AppSettings>(settings);
  // External navigation (agent ui_navigate settingsTab / openSettings) can
  // switch the active tab while the page is already open.
  useEffect(() => {
    if (isOpen) setSection(initialSection);
  }, [initialSection, isOpen]);
  useEffect(() => {
    appController.updateState({ activeSettingsTab: isOpen ? section : null });
    return () => { if (isOpen) appController.updateState({ activeSettingsTab: null }); };
  }, [isOpen, section]);
  // Each settings section opens at its top; keeping the previous section's
  // scroll position can push anchored popovers (for example the accent color
  // picker) above the viewport.
  useEffect(() => {
    if (isOpen) settingsScrollRef.current?.scrollTo({ top: 0 });
  }, [isOpen, section]);
  const [isInstallingEngine, setIsInstallingEngine] = useState(false);
  const [installLogs, setInstallLogs] = useState<string | null>(null);
  // Dirty tracking: any patch marks the draft unsaved; closing with unsaved
  // changes asks the user to discard or apply. Save keeps the panel open.
  const [isDirty, setIsDirty] = useState(false);
  const [showUnsaved, setShowUnsaved] = useState(false);
  const [justSaved, setJustSaved] = useState(false);
  const [isClosing, setIsClosing] = useState(false);
  const [unsavedClosing, setUnsavedClosing] = useState(false);
  const savedTimer = useRef<number | null>(null);
  const closeTimer = useRef<number | null>(null);
  const unsavedCloseTimer = useRef<number | null>(null);
  const unsavedTriggerRef = useRef<HTMLElement | null>(null);
  const settingsScrollRef = useRef<HTMLDivElement | null>(null);
  const closingRef = useRef(false);
  const unsavedClosingRef = useRef(false);
  const savingRef = useRef(false);
  const [isSaving, setIsSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  useEffect(() => () => {
    if (savedTimer.current) window.clearTimeout(savedTimer.current);
    if (closeTimer.current) window.clearTimeout(closeTimer.current);
    if (unsavedCloseTimer.current) window.clearTimeout(unsavedCloseTimer.current);
  }, []);
  const [showIconPreview, setShowIconPreview] = useState(false);
  // Manual update-check state (Settings → System), driven by the same
  // plugin-backed updater service the startup banner uses.
  const [updateStatus, setUpdateStatus] = useState<UpdateStatus>({ state: 'idle' });
  const [engineStatus, setEngineStatus] = useState<{ engine: string; rustAvailable: boolean; reason?: string } | null>(null);
  useEffect(() => {
    if (!isOpen) return;
    if (!('__TAURI_INTERNALS__' in window)) return;
    tauriAPI.getIngestionEngineStatus()
      .then((s) => setEngineStatus(s))
      .catch(() => setEngineStatus(null));
  }, [isOpen, section]);

  // Re-seed the draft whenever the page is (re)opened with fresh settings.
  const [lastOpen, setLastOpen] = useState(isOpen);
  if (isOpen && !lastOpen) {
    setLastOpen(true);
    setDraft({ ...settings, ingestionEngine: settings.ingestionEngine ?? 'python' });
    setInstallLogs(null);
    setEngineStatus(null);
    setSection(initialSection);
    setIsDirty(false);
    setShowUnsaved(false);
    setJustSaved(false);
    setSaveError(null);
    setUpdateStatus({ state: 'idle' });
    setIsClosing(false);
    closingRef.current = false;
    setUnsavedClosing(false);
    unsavedClosingRef.current = false;
  } else if (!isOpen && lastOpen) {
    setLastOpen(false);
  }

  const overlayRef = useDialogFocus<HTMLFieldSetElement>(isOpen);
  // The unsaved guard is nested inside Settings, so the page-level trap stays
  // active. Restore focus explicitly when the guard closes; letting both hooks
  // restore would race when Settings itself closes with the guard open.
  const unsavedDialogRef = useDialogFocus<HTMLDivElement>(isOpen && showUnsaved, false);
  const iconPreviewRef = useDialogFocus<HTMLDivElement>(isOpen && showIconPreview);
  const restoreUnsavedFocus = () => {
    if (unsavedTriggerRef.current?.isConnected) unsavedTriggerRef.current.focus();
  };

  const beginClose = () => {
    if (closingRef.current) return;
    closingRef.current = true;
    setIsClosing(true);
    closeTimer.current = window.setTimeout(() => {
      closingRef.current = false;
      setIsClosing(false);
      onClose();
    }, 120);
  };

  const closeUnsaved = () => {
    if (unsavedClosingRef.current) return;
    unsavedClosingRef.current = true;
    setUnsavedClosing(true);
    unsavedCloseTimer.current = window.setTimeout(() => {
      unsavedClosingRef.current = false;
      setUnsavedClosing(false);
      setShowUnsaved(false);
      restoreUnsavedFocus();
    }, 100);
  };

  // Closing (X, Cancel, Esc) with unsaved changes asks first. Defined before
  // the early return so the Esc effect below can reference it.
  const requestClose = () => {
    if (savingRef.current || closingRef.current) return;
    if (isDirty) {
      unsavedTriggerRef.current =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;
      setUnsavedClosing(false);
      unsavedClosingRef.current = false;
      setShowUnsaved(true);
    } else beginClose();
  };

  // Esc closes settings — but goes through the unsaved-changes guard.
  // Must live above the `if (!isOpen) return null` early return: hooks have
  // to run unconditionally or React throws "rendered more hooks than...".
  useEffect(() => {
    if (!isOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      // A native modal dialog is above Settings; let its own cancel handler
      // dismiss it instead of closing the page behind the overlay.
      if (document.querySelector('dialog[open]')) return;
      if (showIconPreview) {
        setShowIconPreview(false);
        return;
      }
      if (showUnsaved) {
        closeUnsaved();
        return;
      }
      requestClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isOpen, isDirty, showUnsaved, showIconPreview]);

  if (!isOpen) return null;

  // Active AI provider from the registry (drives key placeholder + format hint).
  const aiProvider = getApiProvider(draft.omniRoute.provider);

  const patch = <K extends keyof AppSettings>(key: K, value: AppSettings[K]) => {
    if (savingRef.current) return;
    setJustSaved(false);
    setSaveError(null);
    setIsDirty(true);
    setDraft((d) => ({ ...d, [key]: value }));
  };
  const patchNested = <K extends 'omniRoute' | 'appearance' | 'editor' | 'linking' | 'system'>(
    key: K,
    value: AppSettings[K]
  ) => {
    if (savingRef.current) return;
    setJustSaved(false);
    setSaveError(null);
    setIsDirty(true);
    setDraft((d) => ({ ...d, [key]: value }));
  };
  const applyProviderPatch = (patch: Partial<AppSettings['omniRoute']>) => {
    const next: AppSettings['omniRoute'] = { ...draft.omniRoute, ...patch };
    if (Object.prototype.hasOwnProperty.call(patch, 'credentialRef') && patch.credentialRef === undefined) {
      delete (next as Partial<AppSettings['omniRoute']>).credentialRef;
    }
    patchNested('omniRoute', next);
  };

  const handleSelectFolder = async () => {
    const selected = await tauriAPI.selectFolder();
    if (selected) patch('vaultPath', selected);
  };

  // Providers with a fixed endpoint (canEditBaseUrl unset) always save their
  // registry default, never a stale/custom URL from an older config.
  const normalizeDraft = (d: AppSettings): AppSettings => {
    const withEngine = { ...d, ingestionEngine: d.ingestionEngine ?? 'python' as const };
    const provider = getApiProvider(withEngine.omniRoute.provider);
    if (provider && !provider.canEditBaseUrl && withEngine.omniRoute.baseUrl !== provider.baseUrl) {
      return { ...withEngine, omniRoute: { ...withEngine.omniRoute, baseUrl: provider.baseUrl } };
    }
    return withEngine;
  };

  const save = async (closeAfterSave: boolean) => {
    if (savingRef.current) return;
    savingRef.current = true;
    setIsSaving(true);
    setJustSaved(false);
    setSaveError(null);
    if (showUnsaved) {
      setShowUnsaved(false);
      restoreUnsavedFocus();
    }
    if (savedTimer.current) window.clearTimeout(savedTimer.current);
    try {
      const saved = await onSave(normalizeDraft(draft));
      setDraft(saved);
      setIsDirty(false);
      setJustSaved(true);
      if (closeAfterSave) beginClose();
      else savedTimer.current = window.setTimeout(() => setJustSaved(false), 1600);
    } catch (error) {
      if (error instanceof SettingsApplyError) {
        setDraft(error.savedSettings);
        setIsDirty(false);
        setSaveError('Settings were saved, but could not be fully applied. ' + error.message);
      } else {
        setSaveError('Settings were not saved. Your changes are still here. ' + createErrorDetails(error, 'Please try again.').human);
      }
    } finally {
      savingRef.current = false;
      setIsSaving(false);
    }
  };
  const handleSave = () => { void save(false); };
  const handleApplyAndClose = () => { void save(true); };


  const runInstaller = async () => {
    setIsInstallingEngine(true);
    setInstallLogs(null);
    const res = await tauriAPI.runExtractorInstaller();
    setIsInstallingEngine(false);
    setInstallLogs(res.output);
  };

  // Restart the app. Persists the current draft first (Rust
  // ~/.prism/settings.json is the source of truth read on startup) so
  // unsaved changes survive, then closes and relaunches the whole process.
  const handleRefreshApp = async () => {
    try {
      await tauriAPI.saveRuntimeConfig(draft);
    } catch (e) {
      console.error('Failed to persist settings before refresh:', e);
    }
    try {
      await tauriAPI.relaunchApp();
    } catch (e) {
      console.error('Failed to relaunch app:', e);
      window.location.reload();
    }
  };

  // Manual update check. Runs the same plugin-backed check the startup banner
  // uses; the result is shown inline next to the button.
  const checkForUpdates = async () => {
    if (updateStatus.state === 'checking' || updateStatus.state === 'downloading') return;
    setUpdateStatus({ state: 'checking' });
    // Keep regular browser/Vite previews free of updater IPC calls.
    if (!('__TAURI_INTERNALS__' in window)) {
      setUpdateStatus({ state: 'error', message: 'Updates are only available in the desktop app.' });
      return;
    }
    try {
      const update = await checkForAppUpdate();
      setUpdateStatus(update ? { state: 'available', update } : { state: 'up-to-date' });
    } catch (error) {
      console.warn('[updater] update check failed:', error);
      const details = createErrorDetails(error, 'The update operation failed.');
      setUpdateStatus({ state: 'error', message: `${details.human}\n\nRaw error:\n${details.raw}` });
    }
  };

  const installUpdate = async () => {
    if (updateStatus.state !== 'available') return;
    const update = updateStatus.update;
    setUpdateStatus({ state: 'downloading', update, downloaded: 0 });
    try {
      await downloadAndInstallAppUpdate(update, (downloaded, total) => {
        setUpdateStatus({ state: 'downloading', update, downloaded, total });
      });
      setUpdateStatus({ state: 'installed', version: update.version });
      // Tauri exits automatically while installing on Windows. On macOS/Linux
      // this restarts the newly installed app when the install call returns.
      await tauriAPI.relaunchApp();
    } catch (error) {
      console.error('[updater] install failed:', error);
      const details = createErrorDetails(error, 'The update operation failed.');
      setUpdateStatus({ state: 'error', message: `${details.human}\n\nRaw error:\n${details.raw}` });
    }
  };

  // Download progress shown while an update is being installed.
  const updatePercent =
    updateStatus.state === 'downloading' && updateStatus.total
      ? Math.min(100, Math.round((updateStatus.downloaded / updateStatus.total) * 100))
      : 0;
  const glossActive = isGlossTheme(draft.appearance.themeStyle);
  const glossTheme = isLightMode(draft.appearance.themeMode) ? 'light' : 'dark';

  return (
    <GlisseTheme active={glossActive} theme={glossTheme}>
    <fieldset
      ref={overlayRef}
      disabled={isSaving}
      aria-busy={isSaving}
      role="dialog"
      aria-modal="true"
      aria-labelledby="settings-title"
      data-closing={isClosing}
      tabIndex={-1}
      className="settings-page-overlay fixed inset-0 z-50 m-0 min-w-0 border-0 p-0 flex bg-neutral-950 text-neutral-100"
    >
      {/* Left section nav */}
      <aside className="settings-page-nav w-60 shrink-0 border-r border-slate-900 bg-slate-950/60 flex flex-col">
        <div className="flex items-center justify-between px-5 h-14 border-b border-slate-900 shrink-0">
          <div className="flex items-center gap-2">
            <SlidersHorizontal className="w-4 h-4 text-brand-400" />
            <h2 id="settings-title" tabIndex={-1} data-autofocus className="ui-heading text-sm font-semibold text-slate-100">Settings</h2>
          </div>
          <button
            type="button"
            onClick={requestClose}
            className="text-slate-400 hover:text-slate-200 hover:bg-slate-800 p-1.5 rounded-lg transition-colors"
            title="Close settings (Esc)"
            aria-label="Close settings"
          >
            <X className="w-4 h-4" />
          </button>
        </div>
        <nav aria-label="Settings sections" className="flex-1 overflow-y-auto py-3 px-3 space-y-1">
          {SECTIONS.map((s) => {
            const SectionIcon = s.icon;
            return (
            <button
              key={s.id}
              type="button"
              aria-current={section === s.id ? 'true' : undefined}
              onClick={() => setSection(s.id)}
              className={`settings-section-nav-item w-full flex items-center gap-2.5 px-3 py-2 rounded-lg text-[13px] font-medium transition-colors text-left relative ${
                section === s.id
                  ? 'bg-brand-500/10 text-slate-100 border border-brand-500/20'
                  : 'text-slate-300 hover:text-slate-200 hover:bg-slate-900 border border-transparent'
              }`}
            >
              <SectionIcon className="w-4 h-4" filled={section === s.id} />
              {s.label}
            </button>
            );
          })}
        </nav>
        <div className="shrink-0 px-5 py-3 border-t border-slate-900 text-[11px] font-mono tracking-[0.08em] text-[var(--color-text-muted)]">
          Prism v{APP_VERSION}
        </div>
      </aside>

      {/* Main content */}
      <div className="flex-1 flex flex-col min-w-0 min-h-0">
        <div ref={settingsScrollRef} className="flex-1 min-h-0 overflow-y-auto">
          <div className="max-w-3xl mx-auto px-8 py-8">
            {/* ------------------------- General ------------------------- */}
            {section === 'general' && (
              <div>
                <SectionTitle hint="Where your markdown notes live and how external content is imported.">
                  Vault & Ingestion
                </SectionTitle>

                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <div className="space-y-1.5 mb-4">
                    <label htmlFor="settings-vault-path" className="text-sm font-medium text-slate-300 flex items-center gap-2">
                      <FolderOpen className="w-4 h-4 text-brand-400" /> Note Vault Folder
                    </label>
                    <div className="text-xs text-slate-500">
                      The directory your ingest script outputs files to. All notes, folders and the
                      knowledge graph are indexed from here.
                    </div>
                  </div>
                  <div className="flex gap-2">
                    <input
                      id="settings-vault-path"
                      type="text"
                      aria-label="Note vault folder"
                      value={draft.vaultPath}
                      onChange={(e) => patch('vaultPath', e.target.value)}
                      placeholder="/path/to/your/notes"
                      className="flex-1 bg-slate-950 border border-slate-800 rounded-lg px-3 py-2 text-sm text-slate-200 focus:outline-none focus:border-brand-500"
                    />
                    <ActionButton
                      onClick={handleSelectFolder}
                      themeStyle={draft.appearance.themeStyle}
                      className="gloss-text-button bg-slate-800 hover:bg-slate-700 text-slate-200 text-sm font-medium px-4 py-2 rounded-lg flex items-center gap-1.5 transition-colors border border-slate-700"
                    >
                      <FolderOpen className="w-4 h-4" /> Browse
                    </ActionButton>
                  </div>
                </div>

                <div className="mt-5 rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <div className="flex items-center justify-between mb-3">
                    <label className="text-sm font-medium text-slate-300 flex items-center gap-2">
                      <Terminal className="w-4 h-4 text-brand-400" /> Extractor Engine & Installer
                    </label>
                    <ActionButton
                      onClick={runInstaller}
                      disabled={isInstallingEngine}
                      variant="filled"
                      themeStyle={draft.appearance.themeStyle}
                      className="gloss-text-button text-xs bg-brand-600 hover:bg-brand-500 disabled:opacity-50 text-[color:var(--color-brand-600-contrast)] font-semibold px-3 py-1.5 rounded-lg flex items-center gap-1.5 transition-colors border border-brand-400/20"
                    >
                      {isInstallingEngine ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin text-current" />
                      ) : (
                        <Wrench className="w-3.5 h-3.5" filled />
                      )}
                      {isInstallingEngine ? 'Installing Dependencies...' : 'Run Auto-Installer'}
                    </ActionButton>
                  </div>
                  <div className="text-xs text-slate-500 mb-3">
                    Prism uses a built-in Python extractor. Click{' '}
                    <strong className="text-slate-300">Run Auto-Installer</strong> to set up FFmpeg, a
                    supported Python (3.12 recommended), and the isolated extractor environment. Prism
                    also prepares the environment automatically on first launch.
                  </div>
                  <div className="flex items-center justify-between gap-4 mb-1.5">
                    <label className="text-xs font-medium text-slate-300">Ingestion engine</label>
                    <SelectField
                      value={draft.ingestionEngine ?? 'python'}
                      onChange={(value) => patch('ingestionEngine', value as AppSettings['ingestionEngine'])}
                      options={[
                        { value: 'python', label: 'Python (stable)' },
                        { value: 'rust', label: 'Rust (experimental)' },
                      ]}
                      ariaLabel="Ingestion engine"
                      themeStyle={draft.appearance.themeStyle}
                    />
                  </div>
                  <div className="text-xs text-slate-500 mb-3 leading-relaxed">
                    {(draft.ingestionEngine ?? 'python') === 'python'
                      ? 'Stable default. Rust is not used.'
                      : engineStatus && !engineStatus.rustAvailable
                        ? `Rust runtime unavailable${engineStatus.reason ? ` — ${engineStatus.reason}` : ''} Ingestion will retry once with Python.`
                        : 'Experimental native worker. Failures retry once with Python; cancellation never falls back.'}
                  </div>
                  {installLogs && (
                    <div className="mt-3 p-3 bg-slate-950 border border-slate-800 rounded-lg text-xs font-mono text-slate-300 max-h-40 overflow-y-auto whitespace-pre-wrap select-text">
                      <div className="flex items-center gap-1.5 text-emerald-400 font-semibold mb-1">
                        <CheckCircle2 className="w-4 h-4" filled /> Installer Output Logs
                      </div>
                      {installLogs}
                    </div>
                  )}
                </div>
              </div>
            )}

            {/* --------------------------- AI ---------------------------- */}
            {section === 'ai' && (
              <div>
                <SectionTitle hint="Configure AI provider and model for the AI assistant sidebar panel.">
                  AI assistant
                </SectionTitle>
                <ProviderOnboarding
                  variant="settings"
                  config={draft.omniRoute}
                  onChange={applyProviderPatch}
                />
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5 space-y-4">
                  <div className="space-y-1.5">
                    <label className="text-xs font-medium text-slate-400">Provider</label>
                    <SelectField
                      value={draft.omniRoute.provider}
                      onChange={(id) => {
                        const next = getApiProvider(id);
                        // "None" clears the provider and all derived endpoint,
                        // model and credential fields so nothing stale leaks
                        // into the next provider selection.
                        if (!next) {
                          patchNested('omniRoute', {
                            ...draft.omniRoute,
                            provider: '',
                            baseUrl: '',
                            model: '',
                            apiKey: '',
                            credentialRef: undefined,
                          });
                          return;
                        }
                        const current = getApiProvider(draft.omniRoute.provider);
                        patchNested('omniRoute', {
                          ...draft.omniRoute,
                          provider: next.id,
                          baseUrl: next.baseUrl,
                          model:
                            !draft.omniRoute.model || draft.omniRoute.model === current?.defaultModel
                              ? next.defaultModel
                              : draft.omniRoute.model,
                          // Switching provider clears any key or keychain ref
                          // belonging to the previous provider.
                          apiKey: '',
                          credentialRef: undefined,
                        });
                      }}
                      options={[
                        { value: '', label: 'None — select a provider' },
                        ...API_PROVIDERS.map((p) => ({ value: p.id, label: p.name })),
                      ]}
                      ariaLabel="Provider"
                      themeStyle={draft.appearance.themeStyle}
                      className="w-full"
                    />
                    {aiProvider ? (
                      <p className="text-xs text-slate-500 leading-relaxed">{aiProvider.note}</p>
                    ) : (
                      <p className="text-xs text-amber-500/90 leading-relaxed">
                        Choose a provider above to configure the AI assistant — the fields below
                        unlock once one is selected.
                      </p>
                    )}
                  </div>

                  {/* Extra provider-specific inputs (e.g. Cloudflare Account ID) */}
                  {aiProvider?.extraFields?.map((field) => (
                    <div className="space-y-1.5" key={field.token}>
                      <label className="text-xs font-medium text-slate-400">{field.label}</label>
                      <TextField
                        value={extractTokenValue(draft.omniRoute.baseUrl, field.token)}
                        onChange={(v) =>
                          patchNested('omniRoute', {
                            ...draft.omniRoute,
                            baseUrl: injectTokenValue(draft.omniRoute.baseUrl, field.token, v),
                          })
                        }
                        placeholder={field.placeholder}
                        mono
                        disabled={!aiProvider}
                        ariaLabel={field.label}
                        themeStyle={draft.appearance.themeStyle}
                      />
                      {field.hint && (
                        <p className="text-xs text-slate-500 leading-relaxed">{field.hint}</p>
                      )}
                    </div>
                  ))}

                  {aiProvider && aiProvider.needsKey ? (
                    <div className="space-y-1.5">
                      <label className="text-xs font-medium text-slate-400">API Key</label>
                      <TextField
                        type="password"
                        value={draft.omniRoute.apiKey}
                        onChange={(v) => patchNested('omniRoute', {
                          ...draft.omniRoute,
                          apiKey: v,
                          ...(v ? { credentialRef: undefined } : {}),
                        })}
                        placeholder={draft.omniRoute.credentialRef ? 'Saved securely in system keychain — enter to replace' : aiProvider.keyPlaceholder}
                        mono
                        disabled={!aiProvider}
                        ariaLabel={`${aiProvider.name} API key`}
                        themeStyle={draft.appearance.themeStyle}
                      />
                      {draft.omniRoute.credentialRef && (
                        <p className="text-xs text-emerald-300/90 leading-relaxed" data-keychain-note>
                          Saved securely in system keychain — enter to replace
                        </p>
                      )}
                      {draft.omniRoute.apiKey.trim() &&
                        !isValidKeyForProvider(aiProvider, draft.omniRoute.apiKey) && (
                          <p className="text-xs text-amber-500/90 leading-relaxed">
                            This doesn't look like a {aiProvider.name} API key — expected{' '}
                            {describeKeyFormat(aiProvider)}. Double-check it before saving.
                          </p>
                        )}
                    </div>
                  ) : aiProvider ? (
                    <div className="p-3 bg-slate-950 border border-slate-800 rounded-lg text-xs text-slate-400 leading-relaxed">
                      {aiProvider.name} runs locally — no API key required. Make sure the service
                      is running at <code className="font-mono text-slate-300">{aiProvider.baseUrl}</code>.
                    </div>
                  ) : null}

                  <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
                    <div className="space-y-1.5">
                      <label className="text-xs font-medium text-slate-400">API Base URL</label>
                      {aiProvider && aiProvider.canEditBaseUrl ? (
                        <>
                          <TextField
                            value={draft.omniRoute.baseUrl}
                            onChange={(v) =>
                              patchNested('omniRoute', { ...draft.omniRoute, baseUrl: v })
                            }
                            placeholder={aiProvider.baseUrl}
                            ariaLabel="API base URL"
                            themeStyle={draft.appearance.themeStyle}
                          />
                          <p className="text-xs text-slate-500 leading-relaxed">
                            Defaults to <code className="font-mono">{aiProvider.baseUrl}</code> —
                            change it only if your endpoint differs.
                          </p>
                        </>
                      ) : aiProvider ? (
                        <>
                          <div className="bg-slate-950 border border-slate-800 rounded-lg px-3 py-2 text-sm text-slate-500 font-mono cursor-not-allowed truncate">
                            {draft.omniRoute.baseUrl || aiProvider.baseUrl}
                          </div>
                          <p className="text-xs text-slate-500 leading-relaxed">
                            Fixed endpoint — {aiProvider.name} always uses its default base URL
                            automatically.
                          </p>
                        </>
                      ) : (
                        <TextField
                          value={draft.omniRoute.baseUrl}
                          onChange={(v) =>
                            patchNested('omniRoute', { ...draft.omniRoute, baseUrl: v })
                          }
                          placeholder="https://..."
                          disabled
                          ariaLabel="API base URL"
                          themeStyle={draft.appearance.themeStyle}
                        />
                      )}
                    </div>
                    <div className="space-y-1.5">
                      <label className="text-xs font-medium text-slate-400">Model</label>
                      <TextField
                        value={draft.omniRoute.model}
                        onChange={(v) => patchNested('omniRoute', { ...draft.omniRoute, model: v })}
                        placeholder="gpt-4o"
                        mono
                        disabled={!aiProvider}
                        ariaLabel="Model"
                        themeStyle={draft.appearance.themeStyle}
                      />
                      <p className="text-xs text-amber-500/90 leading-relaxed">
                        Model name must be 100% accurate — it is sent to the provider exactly as
                        typed. Check your provider's docs for the exact model ID.
                      </p>
                    </div>
                  </div>

                  <div className="pt-2 border-t border-slate-800/60">
                    <Field label="Creativity (temperature)">
                      <RangeField
                        label="temperature"
                        value={draft.omniRoute.temperature}
                        onChange={(v) =>
                          patchNested('omniRoute', { ...draft.omniRoute, temperature: v })
                        }
                        min={0}
                        max={2}
                        step={0.1}
                        format={(v) => v.toFixed(1)}
                        disabled={!aiProvider || isSaving}
                        themeStyle={draft.appearance.themeStyle}
                      />
                    </Field>
                    <Field
                      label="Inject user profile into prompts"
                      hint="Prepend your profile below to every AI request so the model knows who it's helping."
                    >
                      <Toggle
                        themeStyle={draft.appearance.themeStyle}
                        ariaLabel="Inject user profile into prompts"
                        checked={draft.omniRoute.injectUserProfile}
                        onChange={(v) =>
                          patchNested('omniRoute', { ...draft.omniRoute, injectUserProfile: v })
                        }
                        disabled={!aiProvider}
                      />
                    </Field>
                    <Field
                      label="User profile"
                      hint="Short context about yourself, e.g. I'm a PhD researcher in quantum computing. Injected only when the toggle above is on."
                    >
                      <textarea
                        value={draft.omniRoute.userProfile}
                        onChange={(e) =>
                          patchNested('omniRoute', { ...draft.omniRoute, userProfile: e.target.value })
                        }
                        rows={3}
                        disabled={!aiProvider}
                        aria-label="User profile"
                        placeholder="e.g. I'm a PhD researcher in quantum computing who likes concise, technical answers."
                        className="w-full max-w-72 bg-slate-950 border border-slate-800 rounded-lg px-3 py-2 text-xs text-slate-200 focus:outline-none focus:border-brand-500 resize-y disabled:opacity-50 disabled:cursor-not-allowed"
                      />
                    </Field>
                  </div>
                </div>
                <div className="mt-6">
                  <AIRoutingSettings
                    draft={draft}
                    setDraft={(updater) => {
                      if (savingRef.current) return;
                      setJustSaved(false);
                      setSaveError(null);
                      setIsDirty(true);
                      setDraft(updater);
                    }}
                  />
                </div>
                <WebSearchMcpSettings />
              </div>
            )}

            {/* ------------------------ Appearance ----------------------- */}
            {section === 'appearance' && (
              <div>
                <SectionTitle hint="How Prism looks and what it opens to on launch.">
                  Appearance
                </SectionTitle>
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  {/* ---- Style Archetype Selector ---- */}
                  <div className="py-3.5 border-b border-slate-800/60">
                    <div className="settings-archetype-row flex items-start justify-between gap-4">
                      <div className="min-w-0">
                        <div className="text-[13px] font-medium text-slate-300">Style Archetype</div>
                        <div className="text-xs text-slate-500 mt-0.5 leading-relaxed">
                          Choose the visual design language for every surface in the app.
                        </div>
                      </div>
                      <div className="shrink-0 flex flex-col gap-2">
                        {([
                          {
                            value: 'industrial' as const,
                            label: 'Industrial Precision',
                            sub: 'Square corners and opaque panels with a razor-sharp technical feel',
                          },
                          {
                            value: 'gloss' as const,
                            label: 'Liquid Gloss',
                            sub: 'Rounded corners and translucent frosted panels with deep blur and azure accents',
                          },
                        ]).map((opt) => {
                          const active = draft.appearance.themeStyle === opt.value;
                          return (
                            <button
                              key={opt.value}
                              type="button"
                              onClick={() =>
                                patchNested('appearance', {
                                  ...draft.appearance,
                                  themeStyle: opt.value,
                                })
                              }
                              className={`settings-archetype-option flex w-full max-w-[420px] items-start gap-3 px-4 py-2.5 border-2 transition-colors text-left ${
                                active
                                  ? 'border-brand-500 bg-brand-500/10'
                                  : 'border-[var(--color-border)] bg-[var(--color-panel)] hover:border-brand-400/60'
                              }`}
                            >
                              <div>
                                <div className="text-[13px] font-medium text-[var(--color-text-hi)]">
                                  {opt.label}
                                </div>
                                <div className="text-xs text-[var(--color-text-muted)]">{opt.sub}</div>
                              </div>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  </div>

                  {/* ---- Gloss Effects ---- */}
                  {draft.appearance.themeStyle === 'gloss' && (
                    <div className="py-3.5 border-b border-slate-800/60">
                      <div className="settings-field-row flex items-center justify-between gap-4">
                        <div className="min-w-0">
                          <div className="text-[13px] font-medium text-slate-300">Gloss effects</div>
                          <div className="text-xs text-slate-500 mt-0.5 leading-relaxed">
                            Full keeps live refraction on every control. Balanced drops the per-control
                            lenses and blur while keeping the tinted glass; Off removes decorative blur
                            entirely for the lightest render.
                          </div>
                        </div>
                        <Segmented
                          themeStyle={draft.appearance.themeStyle}
                          ariaLabel="Gloss effects"
                          options={[
                            { value: 'full', label: 'Full' },
                            { value: 'balanced', label: 'Balanced' },
                            { value: 'off', label: 'Off' },
                          ]}
                          value={draft.appearance.glossEffects ?? 'balanced'}
                          onChange={(v) =>
                            patchNested('appearance', {
                              ...draft.appearance,
                              glossEffects: v as 'full' | 'balanced' | 'off',
                            })
                          }
                        />
                      </div>
                    </div>
                  )}

                  {/* ---- Color Scheme Selector ---- */}
                  <div className="py-3.5 border-b border-slate-800/60">
                    <div className="settings-field-row flex items-center justify-between gap-4">
                      <div className="min-w-0">
                        <div className="text-[13px] font-medium text-slate-300">Color Scheme</div>
                        <div className="text-xs text-slate-500 mt-0.5 leading-relaxed">
                          Dark or light mode applied on top of the chosen style archetype.
                        </div>
                      </div>
                      <Segmented
                        themeStyle={draft.appearance.themeStyle}
                        ariaLabel="Color Scheme"
                        options={[
                          { value: 'dark', label: 'Dark' },
                          { value: 'light', label: 'Light' },
                        ]}
                        value={draft.appearance.themeMode}
                        onChange={(v) =>
                          patchNested('appearance', {
                            ...draft.appearance,
                            themeMode: v as 'dark' | 'light',
                          })
                        }
                      />
                    </div>
                  </div>

                  <Field label="Startup view" hint="Which workspace layout to land on when the app opens.">
                    <Segmented
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Startup view"
                      options={[
                        { value: 'graph', label: 'Graph' },
                        { value: 'editor', label: 'Notes' },
                        { value: 'split', label: 'Note + graph' },
                        { value: 'topics', label: 'Topics' },
                        { value: 'notebook', label: 'Notebook' },
                      ]}
                      value={draft.appearance.startupView}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          startupView: v as AppSettings['appearance']['startupView'],
                        })
                      }
                    />
                  </Field>
                  <Field label="Default graph mode" hint="2D is the default and lighter on CPU; 3D remains available.">
                    <Segmented
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Default graph mode"
                      options={[
                        { value: '2d', label: '2D' },
                        { value: '3d', label: '3D' },
                      ]}
                      value={draft.appearance.defaultGraphMode}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          defaultGraphMode: v as AppSettings['appearance']['defaultGraphMode'],
                        })
                      }
                    />
                  </Field>
                  <Field label="Graph background pattern" hint="The grid/mesh backdrop behind the knowledge graph.">
                    <Segmented
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Graph background pattern"
                      options={[
                        { value: 'grid', label: 'Grid' },
                        { value: 'mesh', label: 'Mesh' },
                        { value: 'solid', label: 'Solid' },
                      ]}
                      value={draft.appearance.backgroundPattern}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          backgroundPattern: v as AppSettings['appearance']['backgroundPattern'],
                        })
                      }
                    />
                  </Field>
                  <Field label="Label quality" hint="'High' renders crisp 3D labels at higher DPI (slightly more GPU).">
                    <Segmented
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Label quality"
                      options={[
                        { value: 'standard', label: 'Standard' },
                        { value: 'high', label: 'High' },
                      ]}
                      value={draft.appearance.labelQuality}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          labelQuality: v as AppSettings['appearance']['labelQuality'],
                        })
                      }
                    />
                  </Field>
                  <Field label="Open AI assistant on start">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Open AI assistant on start"
                      checked={draft.appearance.aiPanelOpenOnStart}
                      onChange={(v) =>
                        patchNested('appearance', { ...draft.appearance, aiPanelOpenOnStart: v })
                      }
                    />
                  </Field>
                  <Field label="Start with sidebar collapsed">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Start with sidebar collapsed"
                      checked={draft.appearance.sidebarCollapsedOnStart}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          sidebarCollapsedOnStart: v,
                        })
                      }
                    />
                  </Field>
                  <Field label="Show LinkHub by default" hint="The link suggestion panel docked at the bottom of the editor.">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Show LinkHub by default"
                      checked={draft.appearance.linkHubVisibleByDefault}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          linkHubVisibleByDefault: v,
                        })
                      }
                    />
                  </Field>
                  <Field label="LinkHub default height">
                    <NumberField
                      label="LinkHub default height"
                      value={draft.appearance.linkHubDefaultHeight}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          linkHubDefaultHeight: v,
                        })
                      }
                      min={140}
                      max={520}
                      suffix="px"
                    />
                  </Field>
                  <Field label="Auto-rotate 3D graph on load" hint="Slowly orbits the camera around the graph when it opens.">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Auto-rotate 3D graph on load"
                      checked={draft.appearance.autoRotateOnLoad}
                      onChange={(v) =>
                        patchNested('appearance', { ...draft.appearance, autoRotateOnLoad: v })
                      }
                    />
                  </Field>
                  <Field label="Auto-rotate speed">
                    <RangeField
                      label="speed"
                      value={draft.appearance.autoRotateSpeed}
                      onChange={(v) =>
                        patchNested('appearance', { ...draft.appearance, autoRotateSpeed: v })
                      }
                      min={0.01}
                      max={3}
                      step={0.05}
                      format={(v) => `${v.toFixed(2)}×`}
                      disabled={isSaving}
                      themeStyle={draft.appearance.themeStyle}
                    />
                  </Field>
                  <Field label="Accent color" hint="Brand accent used across buttons, links, graph nodes and highlights. Applies instantly.">
                    <AccentColorControl
                      value={draft.appearance.accentColor}
                      onChange={(accentColor) =>
                        patchNested('appearance', { ...draft.appearance, accentColor })
                      }
                    />
                  </Field>
                  <Field
                    label="Hover glow color"
                    hint="The soft underglow behind buttons and sliders when you hover them."
                  >
                    <AccentColorControl
                      value={draft.appearance.hoverGlowColor}
                      onChange={(hoverGlowColor) =>
                        patchNested('appearance', { ...draft.appearance, hoverGlowColor })
                      }
                    />
                  </Field>
                  <Field
                    label="Graph node color"
                    hint="Base color for nodes in the 2D and 3D knowledge graphs (active note, existing notes and hover shades are derived from it)."
                  >
                    <AccentColorControl
                      value={draft.appearance.graphNodeColor}
                      onChange={(graphNodeColor) =>
                        patchNested('appearance', { ...draft.appearance, graphNodeColor })
                      }
                    />
                  </Field>
                  {/* Liquid Gloss opacity slider — only shown when the gloss archetype is active */}
                  {draft.appearance.themeStyle === 'gloss' && (
                    <Field
                      label="Glass opaqueness"
                      hint="How opaque the Liquid Gloss shell is. Text surfaces stay at 70% or higher for readability."
                    >
                      <RangeField
                        label="opacity"
                        value={draft.appearance.liquidGlassOpacity}
                        onChange={(v) =>
                          patchNested('appearance', { ...draft.appearance, liquidGlassOpacity: v })
                        }
                        min={MIN_LIQUID_GLASS_OPACITY}
                        max={1}
                        step={0.01}
                        format={(v) => `${Math.round(v * 100)}%`}
                        disabled={isSaving}
                        themeStyle={draft.appearance.themeStyle}
                      />
                    </Field>
                  )}
                  <Field label="Background environment" hint="Viewport-level backdrop rendered behind the application canvas.">
                    <Segmented
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Background environment"
                      options={[
                        { value: 'none', label: 'None' },
                        { value: 'solar-system', label: 'Solar' },
                        { value: 'stars', label: 'Stars' },
                        { value: 'clouds', label: 'Clouds' },
                      ]}
                      value={draft.appearance.backgroundEnvironment}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          backgroundEnvironment: v as AppSettings['appearance']['backgroundEnvironment'],
                        })
                      }
                    />
                  </Field>
                  <Field
                    label="App icon"
                    hint="Pick a Prism logo — shown in the sidebar, title bar and splash screen."
                  >
                    <div className="space-y-4">
                      {APP_ICON_GROUPS.map((group) => (
                        <div key={group.id}>
                          <div className="ui-accent text-xs uppercase font-semibold tracking-wider text-slate-500 mb-1.5">
                            {group.label}
                          </div>
                          <div className="grid grid-cols-3 gap-2 sm:grid-cols-4">
                            {group.icons.map((opt) => {
                              const isActive = draft.appearance.appIcon === opt.id;
                              return (
                                <button
                                  key={opt.id}
                                  type="button"
                                  onClick={() =>
                                    patchNested('appearance', {
                                      ...draft.appearance,
                                      appIcon: opt.id,
                                    })
                                  }
                                  className={`p-2 rounded-lg border-2 transition-all cursor-pointer bg-slate-950 ${
                                    isActive
                                      ? 'border-brand-500'
                                      : 'border-slate-800 hover:border-slate-600'
                                  }`}
                                  title={opt.label}
                                >
                                  <img
                                    key={`${opt.id}-${draft.appearance.themeMode}`}
                                    src={getAppIcon(opt.id, draft.appearance.themeMode)}
                                    alt={opt.label}
                                    className="w-10 h-10 object-contain mx-auto"
                                  />
                                </button>
                              );
                            })}
                          </div>
                        </div>
                      ))}
                      <div className="flex items-center gap-2">
                        <ActionButton
                          onClick={() => setShowIconPreview(true)}
                          themeStyle={draft.appearance.themeStyle}
                          className="text-xs bg-slate-900 hover:bg-slate-800 border border-slate-800 text-slate-300 px-3 py-1.5 rounded-lg transition-colors cursor-pointer"
                        >
                          Preview
                        </ActionButton>
                        {draft.appearance.appIcon && (
                          <ActionButton
                            onClick={() =>
                              patchNested('appearance', { ...draft.appearance, appIcon: '' })
                            }
                            themeStyle={draft.appearance.themeStyle}
                            className="text-xs text-slate-500 hover:text-rose-400 px-2 py-1.5 transition-colors cursor-pointer"
                          >
                            Reset to default
                          </ActionButton>
                        )}
                      </div>
                    </div>
                  </Field>
                  <Field
                    label="Sidebar status text"
                    hint="Shown beside the sidebar logo. Use {date} and {time} for live date/time, e.g. 'Keep building · {date}'."
                  >
                    <TextField
                      value={draft.appearance.sidebarStatusText}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          sidebarStatusText: v,
                        })
                      }
                      placeholder="e.g. Keep building · {date}"
                      maxLength={39}
                      className="w-full max-w-[340px]"
                      ariaLabel="Sidebar status text"
                      themeStyle={draft.appearance.themeStyle}
                    />
                  </Field>
                </div>
              </div>
            )}

            {/* -------------------------- Editor ------------------------- */}
            {section === 'editor' && (
              <div>
                <SectionTitle hint="Typing, rendering and search tuning for the note editor.">
                  Editor
                </SectionTitle>
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <Field label="Default editor mode" hint="The mode a note opens in when you start editing.">
                    <Segmented
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Default editor mode"
                      options={[
                        { value: 'edit', label: 'Source' },
                        { value: 'preview', label: 'Read' },
                      ]}
                      value={draft.editor.defaultMode === 'preview' ? 'preview' : 'edit'}
                      onChange={(v) =>
                        patchNested('editor', {
                          ...draft.editor,
                          defaultMode: v as AppSettings['editor']['defaultMode'],
                        })
                      }
                    />
                  </Field>
                  <Field label="Autosave debounce" hint="Pause after the last keystroke before a save is triggered.">
                    <NumberField
                      label="Autosave debounce"
                      value={draft.editor.autosaveDebounceMs}
                      onChange={(v) => patchNested('editor', { ...draft.editor, autosaveDebounceMs: v })}
                      min={100}
                      max={10000}
                      step={100}
                      suffix="ms"
                    />
                  </Field>
                  <Field label="Full-render line threshold" hint="Notes above this many lines use windowed preview rendering.">
                    <NumberField
                      label="Full-render line threshold"
                      value={draft.editor.fullRenderLineThreshold}
                      onChange={(v) =>
                        patchNested('editor', { ...draft.editor, fullRenderLineThreshold: v })
                      }
                      min={500}
                      max={100000}
                      step={500}
                      suffix="lines"
                    />
                  </Field>
                  <Field label="Find-in-note debounce" hint="Delay between typing in the find box and rescanning the document.">
                    <NumberField
                      label="Find-in-note debounce"
                      value={draft.editor.findDebounceMs}
                      onChange={(v) => patchNested('editor', { ...draft.editor, findDebounceMs: v })}
                      min={100}
                      max={5000}
                      step={100}
                      suffix="ms"
                    />
                  </Field>
                </div>
              </div>
            )}

            {/* ------------------------- Linking ------------------------- */}
            {section === 'linking' && (
              <div>
                <SectionTitle hint="Semantic linking, embeddings and how the knowledge graph is maintained.">
                  Linking & Search
                </SectionTitle>
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <Field label="Auto-link on save" hint="Automatically turn pending link suggestions into [[wikilinks]] when the note is saved. Suggestions you denied are skipped.">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Auto-link on save"
                      checked={draft.linking.autoLinkOnSave}
                      onChange={(v) => patchNested('linking', { ...draft.linking, autoLinkOnSave: v })}
                    />
                  </Field>
                  <Field
                    label="Similarity threshold"
                    hint="Minimum cosine similarity (0–1) for a semantic match to surface. Higher = stricter, fewer suggestions."
                  >
                    <RangeField
                      label="threshold"
                      value={draft.linking.similarityThreshold}
                      onChange={(v) =>
                        patchNested('linking', { ...draft.linking, similarityThreshold: v })
                      }
                      min={0}
                      max={1}
                      step={0.01}
                      format={(v) => v.toFixed(2)}
                      disabled={isSaving}
                      themeStyle={draft.appearance.themeStyle}
                    />
                  </Field>
                  <Field label="Embedding debounce" hint="Pause after a save before the note is re-embedded (debounced + coalesced).">
                    <NumberField
                      label="Embedding debounce"
                      value={draft.linking.embedDebounceMs}
                      onChange={(v) => patchNested('linking', { ...draft.linking, embedDebounceMs: v })}
                      min={0}
                      max={60000}
                      step={500}
                      suffix="ms"
                    />
                  </Field>
                  <Field label="Backfill embeddings on vault open" hint="Embed every note without an embedding when a vault is first opened.">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Backfill embeddings on vault open"
                      checked={draft.linking.backfillOnVaultOpen}
                      onChange={(v) =>
                        patchNested('linking', { ...draft.linking, backfillOnVaultOpen: v })
                      }
                    />
                  </Field>
                  <Field
                    label="Embedding threads"
                    hint="ONNX intra-op thread cap (fastembed). Higher uses more CPU per inference; applied on next launch."
                  >
                    <NumberField
                      label="Embedding threads"
                      value={draft.linking.embeddingThreads}
                      onChange={(v) =>
                        patchNested('linking', { ...draft.linking, embeddingThreads: v })
                      }
                      min={1}
                      max={32}
                      suffix="threads"
                    />
                  </Field>
                  <Field label="Embedding batch size" hint="Notes embedded per inference pass during backfill.">
                    <NumberField
                      label="Embedding batch size"
                      value={draft.linking.embeddingBatchSize}
                      onChange={(v) =>
                        patchNested('linking', { ...draft.linking, embeddingBatchSize: v })
                      }
                      min={1}
                      max={256}
                      suffix="notes"
                    />
                  </Field>
                  <Field label="Persist node positions" hint="Remember where you dragged nodes in the 2D graph between sessions.">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Persist node positions"
                      checked={draft.linking.persistNodePositions}
                      onChange={(v) =>
                        patchNested('linking', { ...draft.linking, persistNodePositions: v })
                      }
                    />
                  </Field>
                </div>
              </div>
            )}

            {/* ------------------------- System -------------------------- */}
            {section === 'system' && (
              <div>
                <SectionTitle hint="Background services and data retention.">
                  System
                </SectionTitle>
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <Field label="Watch the vault" hint="React to external file changes so the sidebar and graph stay in sync.">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Watch the vault"
                      checked={draft.system.watchVault}
                      onChange={(v) => patchNested('system', { ...draft.system, watchVault: v })}
                    />
                  </Field>
                  <Field label="Sync H1 headings on startup" hint="Rewrite each note's H1 to match its filename if they've drifted.">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Sync H1 headings on startup"
                      checked={draft.system.syncH1OnStartup}
                      onChange={(v) => patchNested('system', { ...draft.system, syncH1OnStartup: v })}
                    />
                  </Field>
                  <Field
                    label="Version history retention"
                    hint="Delete version-history rows older than this many days (0 = keep everything)."
                  >
                    <NumberField
                      label="Version history retention"
                      value={draft.system.versionRetentionDays}
                      onChange={(v) => patchNested('system', { ...draft.system, versionRetentionDays: v })}
                      min={0}
                      max={3650}
                      suffix="days"
                    />
                  </Field>
                  <Field
                    label="Refresh app"
                    hint="Restart the Prism window. Any unsaved changes are saved first, and settings that only apply on launch take effect."
                  >
                    <ActionButton
                      onClick={handleRefreshApp}
                      themeStyle={draft.appearance.themeStyle}
                      className="bg-slate-800 hover:bg-slate-700 text-slate-200 text-sm font-medium px-4 py-2 rounded-lg flex items-center gap-1.5 transition-colors border border-slate-700 cursor-pointer"
                    >
                      <RotateCw className="w-4 h-4" /> Refresh App
                    </ActionButton>
                  </Field>
                  <Field
                    label="Check for updates"
                    hint="Check the update server for a newer version of Prism and install it right here."
                  >
                    <div className="flex flex-col items-end gap-2">
                      <ActionButton
                        onClick={checkForUpdates}
                        disabled={
                          updateStatus.state === 'checking' ||
                          updateStatus.state === 'downloading' ||
                          updateStatus.state === 'installed'
                        }
                        themeStyle={draft.appearance.themeStyle}
                        className="bg-slate-800 hover:bg-slate-700 text-slate-200 text-sm font-medium px-4 py-2 rounded-lg flex items-center gap-1.5 transition-colors border border-slate-700 cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
                      >
                        {updateStatus.state === 'checking' ? (
                          <Loader2 className="w-4 h-4 animate-spin" />
                        ) : (
                          <Download className="w-4 h-4" />
                        )}
                        {updateStatus.state === 'checking'
                          ? 'Checking...'
                          : updateStatus.state === 'available'
                            ? 'Update available'
                            : 'Check for updates'}
                      </ActionButton>

                      {updateStatus.state === 'up-to-date' && (
                        <div className="flex items-center gap-1.5 text-xs text-emerald-400">
                          <CheckCircle2 className="w-3.5 h-3.5" filled /> You're on the latest version.
                        </div>
                      )}

                      {updateStatus.state === 'error' && (
                        <div className="max-w-full text-right text-xs leading-relaxed text-rose-400 break-words whitespace-pre-wrap sm:max-w-[260px]">
                          {updateStatus.message}
                        </div>
                      )}

                      {updateStatus.state === 'available' && (
                        <div className="flex flex-col items-end gap-2">
                          <ActionButton
                            onClick={installUpdate}
                            variant="filled"
                            themeStyle={draft.appearance.themeStyle}
                            className="bg-brand-500 hover:bg-brand-400 text-[color:var(--color-brand-contrast)] text-xs font-semibold px-3 py-1.5 rounded-lg flex items-center gap-1.5 transition-colors cursor-pointer"
                          >
                            <RotateCw className="w-3.5 h-3.5" /> Install and restart
                          </ActionButton>
                          <div className="max-w-full text-right text-xs leading-relaxed text-slate-500 whitespace-pre-wrap sm:max-w-[260px]">
                            {updateNotes(updateStatus.update)}
                          </div>
                        </div>
                      )}

                      {updateStatus.state === 'downloading' && (
                        <div className="w-52">
                          <div className="mb-1 flex justify-between text-xs text-slate-500">
                            <span>Downloading update</span>
                            <span>{updateStatus.total ? `${updatePercent}%` : 'Preparing...'}</span>
                          </div>
                          <div className="h-1.5 overflow-hidden bg-slate-800">
                            <div
                              className="h-full bg-brand-500 transition-[width] duration-150"
                              style={{ width: `${updatePercent}%` }}
                            />
                          </div>
                        </div>
                      )}

                      {updateStatus.state === 'installed' && (
                        <div className="flex items-center gap-1.5 text-xs text-emerald-400">
                          <CheckCircle2 className="w-3.5 h-3.5" filled /> Prism {updateStatus.version}{' '}
                          installed — restarting...
                        </div>
                      )}
                    </div>
                  </Field>
                </div>
              </div>
            )}
          </div>
        </div>

        {saveError && <div role="alert" className="shrink-0 px-8 py-3 text-sm text-amber-300 bg-slate-950">{saveError}</div>}
        {/* Footer */}
        <div className="settings-savebar shrink-0 px-8 py-4 border-t border-slate-900 bg-slate-950/60 flex items-center justify-between">
          <div className="settings-savebar-hint text-xs text-slate-600 flex items-center gap-1.5">
            <RotateCw className="w-3 h-3" />
            Some changes (embedding threads) apply on the next launch.
          </div>
          <div className="settings-savebar-actions flex gap-2 items-center">
            <ActionButton
              onClick={requestClose}
              disabled={isSaving}
              themeStyle={draft.appearance.themeStyle}
              className="gloss-text-button px-4 py-2 text-sm font-medium text-slate-300 hover:text-slate-100 hover:bg-slate-800 rounded-lg transition-colors"
            >
              Cancel
            </ActionButton>
            <ActionButton
              onClick={handleApplyAndClose}
              disabled={isSaving}
              themeStyle={draft.appearance.themeStyle}
              className="gloss-text-button whitespace-nowrap px-3 py-2 text-xs font-medium text-slate-300 hover:text-[var(--color-text-hi)] hover:bg-slate-800 border border-slate-800 rounded-lg transition-colors"
              title="Apply changes and close settings"
            >
              Apply & Close
            </ActionButton>
            <ActionButton
              onClick={handleSave}
              disabled={isSaving}
              variant="filled"
              themeStyle={draft.appearance.themeStyle}
              className={`gloss-text-button whitespace-nowrap px-4 py-2 bg-gradient-to-r from-brand-500 to-brand-600 hover:from-brand-400 hover:to-brand-500 text-[color:var(--color-brand-600-contrast)] text-sm font-medium rounded-lg flex items-center gap-1.5 shadow-md shadow-brand-500/10 hover:shadow-brand-500/20 transition-all border border-brand-400/20 ${
                justSaved ? 'from-emerald-500 to-emerald-600 hover:from-emerald-400 hover:to-emerald-500' : ''
              }`}
            >
              {isSaving ? (
                <><Loader2 className="w-4 h-4 animate-spin" /> Saving…</>
              ) : justSaved ? (
                <>
                  <CheckCircle2 className="w-4 h-4" filled /> Saved
                </>
              ) : (
                <>
                  <Save className="w-4 h-4" filled /> Save Changes
                </>
              )}
            </ActionButton>
          </div>
        </div>
      </div>

      {/* App icon preview popup — square, fills the settings panel height */}
      {showIconPreview && (
        <div
          className="fixed inset-0 z-[80] flex items-center justify-center bg-black/60 backdrop-blur-sm"
          onClick={() => setShowIconPreview(false)}
        >
          <div
            ref={iconPreviewRef}
            role="dialog"
            aria-modal="true"
            aria-label="App icon preview"
            tabIndex={-1}
            className="relative bg-panel border border-slate-800 rounded-2xl shadow-2xl flex items-center justify-center p-6"
            style={{ height: 'min(94vh, 94vw)', width: 'min(94vh, 94vw)' }}
            onClick={(e) => e.stopPropagation()}
          >
            <button
              type="button"
              onClick={() => setShowIconPreview(false)}
              className="absolute top-3 right-3 text-slate-400 hover:text-slate-200 hover:bg-slate-800 p-1.5 rounded-lg transition-colors"
              title="Close preview"
              aria-label="Close app icon preview"
            >
              <X className="w-4 h-4" />
            </button>
            <img
              key={draft.appearance.themeMode}
              src={getAppIcon(draft.appearance.appIcon, draft.appearance.themeMode)}
              alt="App icon preview"
              className="w-full h-full object-contain"
            />
          </div>
        </div>
      )}

      {/* Unsaved-changes guard: blurred backdrop + discard/apply choice */}
      {showUnsaved && (
        <div
          className="settings-unsaved-backdrop fixed inset-0 z-[70] flex items-center justify-center backdrop-blur-sm"
          data-closing={unsavedClosing}
          onMouseDown={(event) => {
            if (event.button === 0 && event.target === event.currentTarget) closeUnsaved();
          }}
        >
          <div
            ref={unsavedDialogRef}
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="settings-unsaved-title"
            aria-describedby="settings-unsaved-message"
            data-closing={unsavedClosing}
            className="settings-unsaved-dialog w-80 max-w-[calc(100vw-2rem)] border rounded-xl p-5 shadow-2xl"
          >
            <h3 id="settings-unsaved-title" className="ui-heading settings-unsaved-title text-sm font-semibold mb-1.5">Unsaved changes</h3>
            <p id="settings-unsaved-message" className="settings-unsaved-message text-xs leading-relaxed mb-4">
              You have unsaved changes in Settings. What would you like to do?
            </p>
            <div className="flex flex-col gap-2">
              <button
                type="button"
                onClick={handleApplyAndClose}
                className="settings-unsaved-apply w-full text-xs font-semibold px-3 py-2 rounded-lg transition-colors cursor-pointer"
              >
                Apply changes & close
              </button>
              <button
                type="button"
                onClick={() => {
                  setShowUnsaved(false);
                  restoreUnsavedFocus();
                  beginClose();
                }}
                className="settings-unsaved-discard w-full text-xs px-3 py-2 rounded-lg transition-colors cursor-pointer"
              >
                Discard changes
              </button>
              <button
                type="button"
                data-autofocus
                onClick={closeUnsaved}
                className="settings-unsaved-keep w-full text-xs px-3 py-2 transition-colors cursor-pointer"
              >
                Keep editing
              </button>
            </div>
          </div>
        </div>
      )}
    </fieldset>
    </GlisseTheme>
  );
};
