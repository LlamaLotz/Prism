import { AIRoutingSettings } from './AIRoutingSettings';
import { ProviderOnboarding } from './ProviderOnboarding';
import { WebSearchMcpSettings } from './WebSearchMcpSettings';
import { ResearchSettings } from './ResearchSettings';
import { RecentlyDeleted } from './RecentlyDeleted';
import { appController } from '../services/appController';
import { toast } from '../services/toast';
import { DEFAULT_SETTINGS, MIN_LIQUID_GLASS_OPACITY, clampBrainNodeSize } from '../defaultSettings';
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
  Network,
  Trash2,
  Upload,
  ShieldCheck,
} from './icons';
import {
  AppSettings,
  SettingsApplyError,
  tauriAPI,
  type CustomFontEntry,
  type LocalLlmTierStatus,
} from '../types';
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
  KILO_FREE_SUGGESTIONS,
  OPENAI_CHATGPT_SUGGESTIONS,
} from '../services/apiProviders';
import { providerListModels } from '../services/providerRuntime';
import { localLlmStatus } from '../services/localLlm';
import {
  applyTypographySettings,
  customFontStack,
  deleteCustomFont,
  fontOptionsFor,
  importCustomFont,
  listCustomFonts,
  loadCustomFontsIntoDocument,
  resolveFontStack,
  unloadCustomFontFromDocument,
  type FontOptionDefinition,
} from '../services/fonts';
import { OpenRouterFreeModels } from './OpenRouterFreeModels';
import { ProviderModelChips, isKiloFreeModel } from './ProviderModelChips';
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

export type SectionId = 'general' | 'ai' | 'appearance' | 'graph' | 'editor' | 'linking' | 'system';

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
  { id: 'graph', label: 'Graph', icon: Network },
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
      <div className="settings-field-control shrink-0 min-w-0 max-w-full">{children}</div>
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
          className="min-w-[3.25rem] px-2 bg-[var(--color-surface)] border border-[var(--color-brand-500,#38BDF8)] rounded py-0.5 text-xs text-[var(--color-text-hi)] focus:outline-none tabular-nums text-center font-semibold"
        />
      ) : (
        <button
          type="button"
          onClick={startEdit}
          disabled={disabled}
          title="Click to type a value"
          className="px-2 min-w-[3.25rem] text-center text-xs text-[var(--color-text-body)] font-semibold hover:text-[var(--color-brand-500,#38BDF8)] tabular-nums cursor-text transition-colors disabled:cursor-not-allowed"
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
          aria-pressed={value === o.value}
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
  options: { value: string; label: string; disabled?: boolean }[];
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
        <option key={option.value} value={option.value} disabled={option.disabled}>
          {option.label}
        </option>
      ))}
    </select>
  );
};

const FontSelect: React.FC<{
  id: string;
  label: string;
  value: string;
  onChange: (value: string) => void;
  bundled: FontOptionDefinition[];
  custom: FontOptionDefinition[];
}> = ({ id, label, value, onChange, bundled, custom }) => (
  <div className="settings-typography__field">
    <label htmlFor={id}>{label}</label>
    <select
      id={id}
      aria-label={label}
      className="settings-font-select"
      value={value}
      onChange={(event) => onChange(event.target.value)}
    >
      <optgroup label="Bundled">
        {bundled.map((font) => (
          <option key={font.id} value={font.id}>
            {font.label}
          </option>
        ))}
      </optgroup>
      {custom.length > 0 && (
        <optgroup label="Custom">
          {custom.map((font) => (
            <option key={font.id} value={font.id}>
              {font.label}
            </option>
          ))}
        </optgroup>
      )}
    </select>
  </div>
);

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

  // Typography (bundled + custom fonts) and downloaded Qwen 3.5 tiers.
  const [customFonts, setCustomFonts] = useState<CustomFontEntry[]>([]);
  const [importingFont, setImportingFont] = useState(false);
  const [fontError, setFontError] = useState('');
  const [fontNotice, setFontNotice] = useState('');
  const [installedLocalTiers, setInstalledLocalTiers] = useState<LocalLlmTierStatus[]>([]);
  useEffect(() => {
    if (!isOpen) return undefined;
    let alive = true;
    const loadFonts = async () => {
      const fonts = await listCustomFonts();
      if (!alive) return;
      setCustomFonts(fonts);
      void loadCustomFontsIntoDocument(fonts);
    };
    const loadLocalTiers = async () => {
      if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return;
      try {
        const status = await localLlmStatus();
        if (!alive) return;
        setInstalledLocalTiers(
          Array.isArray(status?.tiers) ? status.tiers.filter((tier) => tier.installed) : [],
        );
      } catch {
        /* Local models are optional. */
      }
    };
    void loadFonts();
    void loadLocalTiers();
    const onFontsChanged = () => {
      void loadFonts();
    };
    const onLocalChanged = () => {
      void loadLocalTiers();
    };
    window.addEventListener('prism:custom-fonts-changed', onFontsChanged);
    window.addEventListener('prism:local-llm-changed', onLocalChanged);
    return () => {
      alive = false;
      window.removeEventListener('prism:custom-fonts-changed', onFontsChanged);
      window.removeEventListener('prism:local-llm-changed', onLocalChanged);
    };
  }, [isOpen]);

  // Re-seed the draft whenever the page is (re)opened with fresh settings.
  const [lastOpen, setLastOpen] = useState(isOpen);
  if (isOpen && !lastOpen) {
    setLastOpen(true);
    // Backfill the newly added default fields for pages mounted without App
    // boot's deep merge (e.g. the settings harness).
    setDraft({
      ...settings,
      ingestionEngine: settings.ingestionEngine ?? 'python',
      appearance: { ...DEFAULT_SETTINGS.appearance, ...settings.appearance },
      linking: { ...DEFAULT_SETTINGS.linking, ...settings.linking },
      omniRoute: { ...DEFAULT_SETTINGS.omniRoute, ...settings.omniRoute },
      study: { minWorkers: 1, maxWorkers: 4, ...settings.study },
    });
    setInstallLogs(null);
    setEngineStatus(null);
    setFontError('');
    setFontNotice('');
    setSection(initialSection);
    setIsDirty(false);
    setShowUnsaved(false);
    setJustSaved(false);
    toast.dismissKey('settings-save-error');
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

  // Typography previews live across the whole app while Settings is open, so
  // picking a face updates the chrome, editor and preview immediately. Cancel
  // or closing without saving restores the saved typography choices.
  const savedAppearanceRef = useRef(settings.appearance);
  savedAppearanceRef.current = settings.appearance;
  const customFontsRef = useRef(customFonts);
  customFontsRef.current = customFonts;
  useEffect(() => {
    if (!isOpen) return;
    applyTypographySettings(draft.appearance, customFonts);
    return () => {
      applyTypographySettings(savedAppearanceRef.current, customFontsRef.current);
    };
  }, [
    isOpen,
    customFonts,
    draft.appearance.uiFont,
    draft.appearance.editorFont,
    draft.appearance.monoFont,
  ]);

  if (!isOpen) return null;

  // Active AI provider from the registry (drives key placeholder + format hint).
  const aiProvider = getApiProvider(draft.omniRoute.provider);
  const oauthSignedIn =
    (aiProvider?.id === 'kilo' || aiProvider?.id === 'openai') &&
    draft.omniRoute.authMode === 'oauth';
  const oauthSignedInLabel =
    aiProvider?.id === 'kilo' ? 'Signed in with Kilo AI Gateway' : 'Signed in with ChatGPT';

  const patch = <K extends keyof AppSettings>(key: K, value: AppSettings[K]) => {
    if (savingRef.current) return;
    setJustSaved(false);
    toast.dismissKey('settings-save-error');
    setIsDirty(true);
    setDraft((d) => ({ ...d, [key]: value }));
  };
  const patchNested = <K extends 'omniRoute' | 'appearance' | 'editor' | 'linking' | 'system' | 'study'>(
    key: K,
    value: AppSettings[K]
  ) => {
    if (savingRef.current) return;
    setJustSaved(false);
    toast.dismissKey('settings-save-error');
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
    const rawStudy = d.study ?? { minWorkers: 1, maxWorkers: 4 };
    const clampWorkers = (value: unknown, fallback: number) => {
      const numeric = typeof value === 'number' && Number.isFinite(value) ? Math.round(value) : fallback;
      return Math.min(8, Math.max(1, numeric));
    };
    const minWorkers = clampWorkers(rawStudy.minWorkers, 1);
    const maxWorkers = Math.max(minWorkers, clampWorkers(rawStudy.maxWorkers, 4));
    const withEngine = {
      ...d,
      ingestionEngine: d.ingestionEngine ?? ('python' as const),
      study: { minWorkers, maxWorkers },
    };
    const provider = getApiProvider(withEngine.omniRoute.provider);
    if (provider && !provider.canEditBaseUrl && withEngine.omniRoute.baseUrl !== provider.baseUrl) {
      return { ...withEngine, omniRoute: { ...withEngine.omniRoute, baseUrl: provider.baseUrl } };
    }
    return withEngine;
  };

  /** Imports a custom .ttf/.otf/.woff2 through the desktop font store. */
  const handleImportCustomFont = async () => {
    if (importingFont) return;
    setImportingFont(true);
    setFontError('');
    setFontNotice('');
    try {
      const entry = await importCustomFont();
      if (!entry) {
        const hasBridge = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
        setFontNotice(hasBridge ? 'Font import was cancelled.' : 'Font import is available in the desktop app.');
        return;
      }
      setCustomFonts((previous) =>
        previous.some((font) => font.id === entry.id)
          ? previous.map((font) => (font.id === entry.id ? entry : font))
          : [...previous, entry],
      );
      await loadCustomFontsIntoDocument([entry]);
      if (typeof window !== 'undefined') {
        window.dispatchEvent(new CustomEvent('prism:custom-fonts-changed'));
      }
      setFontNotice(`${entry.family} added.`);
    } catch (error) {
      setFontError(String((error as Error)?.message ?? error));
    } finally {
      setImportingFont(false);
    }
  };

  /** Deletes a custom font and resets selectors still pointing at it. */
  const handleDeleteCustomFont = async (font: CustomFontEntry) => {
    setFontError('');
    setFontNotice('');
    const ok = await deleteCustomFont(font.id);
    if (!ok) {
      setFontError(`Could not delete ${font.family}.`);
      return;
    }
    unloadCustomFontFromDocument(font.id);
    setCustomFonts((previous) => previous.filter((entry) => entry.id !== font.id));
    const value = `custom:${font.id}`;
    const appearance = draft.appearance;
    const inUse =
      appearance.uiFont === value || appearance.editorFont === value || appearance.monoFont === value;
    if (inUse) {
      setDraft((previous) => {
        const current = previous.appearance;
        return {
          ...previous,
          appearance: {
            ...current,
            ...(current.uiFont === value ? { uiFont: 'theme-default' } : {}),
            ...(current.editorFont === value ? { editorFont: '' } : {}),
            ...(current.monoFont === value ? { monoFont: '' } : {}),
          },
        };
      });
      setIsDirty(true);
    }
    if (typeof window !== 'undefined') {
      window.dispatchEvent(new CustomEvent('prism:custom-fonts-changed'));
    }
    setFontNotice(`${font.family} deleted.`);
  };

  // OAuth completion / Google AI Studio key connect persists immediately to
  // ~/.prism/settings.json instead of waiting for the manual Save button.
  const autoSaveProviderPatch = async (patch: Partial<AppSettings['omniRoute']>) => {
    if (savingRef.current) return;
    applyProviderPatch(patch);
    const nextRoute: AppSettings['omniRoute'] = { ...draft.omniRoute, ...patch };
    if (
      Object.prototype.hasOwnProperty.call(patch, 'credentialRef') &&
      patch.credentialRef === undefined
    ) {
      delete (nextRoute as Partial<AppSettings['omniRoute']>).credentialRef;
    }
    const nextDraft = normalizeDraft({ ...draft, omniRoute: nextRoute });
    savingRef.current = true;
    setIsSaving(true);
    setJustSaved(false);
    toast.dismissKey('settings-save-error');
    if (savedTimer.current) window.clearTimeout(savedTimer.current);
    try {
      const saved = await onSave(nextDraft);
      setDraft(saved);
      setIsDirty(false);
      setJustSaved(true);
      savedTimer.current = window.setTimeout(() => setJustSaved(false), 1600);
    } catch (error) {
      if (error instanceof SettingsApplyError) {
        setDraft(error.savedSettings);
        setIsDirty(false);
        toast.error('Settings were saved, but could not be fully applied. ' + error.message, {
          key: 'settings-save-error',
          title: 'Settings saved with warnings',
        });
      } else {
        toast.error(
          'Settings were not saved. Your changes are still here. ' +
            createErrorDetails(error, 'Please try again.').human,
          { key: 'settings-save-error', title: 'Settings not saved' },
        );
      }
    } finally {
      savingRef.current = false;
      setIsSaving(false);
    }
  };

  const save = async (closeAfterSave: boolean) => {
    if (savingRef.current) return;
    savingRef.current = true;
    setIsSaving(true);
    setJustSaved(false);
    toast.dismissKey('settings-save-error');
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
        toast.error('Settings were saved, but could not be fully applied. ' + error.message, {
          key: 'settings-save-error',
          title: 'Settings saved with warnings',
        });
      } else {
        toast.error('Settings were not saved. Your changes are still here. ' + createErrorDetails(error, 'Please try again.').human, {
          key: 'settings-save-error',
          title: 'Settings not saved',
        });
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
  const uiFontOptions = fontOptionsFor('ui', customFonts);
  const editorFontOptions = fontOptionsFor('editor', customFonts);
  const monoFontOptions = fontOptionsFor('mono', customFonts);
  const colorSchemeValue =
    draft.appearance.themeMode === 'light'
      ? 'light'
      : draft.appearance.darkVariant === 'pure-black'
        ? 'pure-black'
        : 'dark';

  return (
    <GlisseTheme active={glossActive} theme={glossTheme}>
    <fieldset
      ref={overlayRef}
      disabled={isSaving}
      aria-busy={isSaving}
      role="dialog"
      aria-modal="true"
      aria-labelledby="settings-title"
      data-region="settings"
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
                <SectionTitle hint="Where your notes live and how content is imported.">
                  Vault & Ingestion
                </SectionTitle>

                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <div className="space-y-1.5 mb-4">
                    <label htmlFor="settings-vault-path" className="text-sm font-medium text-slate-300 flex items-center gap-2">
                      <FolderOpen className="w-4 h-4 text-brand-400" /> Note Vault Folder
                    </label>
                    <div className="text-xs text-slate-500">
                      Every note, folder and graph node is indexed from here.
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

                {settings.vaultPath && <RecentlyDeleted key={settings.vaultPath} />}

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
                    Sets up FFmpeg, Python 3.12, and the isolated extractor environment.
                  </div>
                  <div className="flex items-center justify-between gap-4 mb-1.5">
                    <label className="text-xs font-medium text-slate-300">Ingestion engine</label>
                    <SelectField
                      value={draft.ingestionEngine ?? 'python'}
                      onChange={(value) => patch('ingestionEngine', value as AppSettings['ingestionEngine'])}
                      options={[
                        { value: 'python', label: 'Python (stable)' },
                        // A stored choice of Rust stays selectable.
                        engineStatus && !engineStatus.rustAvailable && draft.ingestionEngine !== 'rust'
                          ? { value: 'rust', label: 'Rust (not included in this version)', disabled: true }
                          : { value: 'rust', label: 'Rust (experimental)' },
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
                <SectionTitle hint="Provider, model and web search.">
                  AI assistant
                </SectionTitle>
                <ProviderOnboarding
                  variant="settings"
                  config={draft.omniRoute}
                  onChange={applyProviderPatch}
                  onAutoSave={autoSaveProviderPatch}
                />
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5 space-y-4" data-settings-provider-card>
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
                            authMode: 'api_key',
                            accountLabel: undefined,
                            oauthProvider: undefined,
                            tokenExpiresAt: undefined,
                          });
                          return;
                        }
                        const current = getApiProvider(draft.omniRoute.provider);
                        const local = next.id === 'prism-local';
                        patchNested('omniRoute', {
                          ...draft.omniRoute,
                          provider: next.id,
                          baseUrl: next.baseUrl,
                          model: local
                            ? installedLocalTiers[0]?.id ?? ''
                            : !draft.omniRoute.model || draft.omniRoute.model === current?.defaultModel
                              ? next.defaultModel
                              : draft.omniRoute.model,
                          // Switching provider clears any key or keychain ref
                          // belonging to the previous provider.
                          apiKey: '',
                          credentialRef: undefined,
                          authMode: local ? 'local' : 'api_key',
                          accountLabel: undefined,
                          oauthProvider: undefined,
                          tokenExpiresAt: undefined,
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
                        Choose a provider to unlock the fields below.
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

                  {aiProvider && aiProvider.needsKey && oauthSignedIn ? (
                    <div className="space-y-1.5" data-oauth-auth={aiProvider.id}>
                      <label className="text-xs font-medium text-slate-400">Authentication</label>
                      <div className="flex flex-wrap items-center gap-2.5">
                        <span
                          className="settings-oauth-pill"
                          role="status"
                          data-oauth-pill={aiProvider.id}
                        >
                          <ShieldCheck className="w-3.5 h-3.5" aria-hidden="true" />
                          {oauthSignedInLabel}
                        </span>
                        {draft.omniRoute.accountLabel && (
                          <span className="text-xs text-slate-500">
                            {draft.omniRoute.accountLabel}
                          </span>
                        )}
                        <button
                          type="button"
                          className="settings-oauth-switch"
                          onClick={() =>
                            patchNested('omniRoute', {
                              ...draft.omniRoute,
                              authMode: 'api_key',
                              apiKey: '',
                              credentialRef: undefined,
                              accountLabel: undefined,
                              oauthProvider: undefined,
                              tokenExpiresAt: undefined,
                            })
                          }
                        >
                          Use API key instead
                        </button>
                      </div>
                      <p className="text-xs text-slate-500 leading-relaxed">
                        Signed in through the browser; access token stored in the system keychain.
                      </p>
                    </div>
                  ) : aiProvider && aiProvider.needsKey ? (
                    <div className="space-y-1.5">
                      <label className="text-xs font-medium text-slate-400">API Key</label>
                      <TextField
                        type="password"
                        value={draft.omniRoute.apiKey}
                        onChange={(v) => patchNested('omniRoute', {
                          ...draft.omniRoute,
                          apiKey: v,
                          ...(v ? {
                            credentialRef: undefined,
                            authMode: 'api_key',
                            accountLabel: undefined,
                            oauthProvider: undefined,
                            tokenExpiresAt: undefined,
                          } : {}),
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
                            Expected key format: {describeKeyFormat(aiProvider)}.
                          </p>
                        )}
                    </div>
                  ) : aiProvider && aiProvider.id !== 'prism-local' ? (
                    <div className="p-3 bg-slate-950 border border-slate-800 rounded-lg text-xs text-slate-400 leading-relaxed">
                      {aiProvider.name} runs locally — no API key required at{' '}
                      <code className="font-mono text-slate-300">{aiProvider.baseUrl}</code>.
                    </div>
                  ) : null}

                  {aiProvider?.id === 'prism-local' ? (
                    <div className="space-y-1.5" data-prism-local-model>
                      <label className="text-xs font-medium text-slate-400" htmlFor="settings-prism-local-model">
                        Model
                      </label>
                      <SelectField
                        themeStyle={draft.appearance.themeStyle}
                        ariaLabel="Model"
                        className="w-full max-w-sm"
                        disabled={installedLocalTiers.length === 0}
                        value={
                          draft.omniRoute.model || installedLocalTiers[0]?.id || ''
                        }
                        onChange={(v) =>
                          patchNested('omniRoute', { ...draft.omniRoute, model: v })
                        }
                        options={
                          installedLocalTiers.length > 0
                            ? [
                                ...(draft.omniRoute.model &&
                                !installedLocalTiers.some((tier) => tier.id === draft.omniRoute.model)
                                  ? [
                                      {
                                        value: draft.omniRoute.model,
                                        label: `${draft.omniRoute.model} (not installed)`,
                                      },
                                    ]
                                  : []),
                                ...installedLocalTiers.map((tier) => ({
                                  value: tier.id,
                                  label: tier.label || tier.id,
                                })),
                              ]
                            : [{ value: '', label: 'No local model downloaded' }]
                        }
                      />
                      <p className="text-xs text-slate-500 leading-relaxed">
                        {installedLocalTiers.length > 0
                          ? 'Runs offline through Prism Local (Qwen 3.5) — no API key or base URL needed.'
                          : 'No Qwen 3.5 model is downloaded yet. Open the Qwen 3.5 (Optional) tab in Quick setup above to download one.'}
                      </p>
                    </div>
                  ) : (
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
                            Default: <code className="font-mono">{aiProvider.baseUrl}</code>
                          </p>
                        </>
                      ) : aiProvider ? (
                        <>
                          <div className="bg-slate-950 border border-slate-800 rounded-lg px-3 py-2 text-sm text-slate-500 font-mono cursor-not-allowed truncate">
                            {draft.omniRoute.baseUrl || aiProvider.baseUrl}
                          </div>
                          <p className="text-xs text-slate-500 leading-relaxed">Fixed endpoint.</p>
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
                        Sent exactly as typed.
                      </p>
                      {draft.omniRoute.provider === 'openrouter' && (
                        <div className="pt-1.5">
                          <OpenRouterFreeModels
                            selected={draft.omniRoute.model}
                            disabled={isSaving}
                            onSelect={(modelId) =>
                              patchNested('omniRoute', { ...draft.omniRoute, model: modelId })
                            }
                            loadModels={async () => {
                              const response = await providerListModels({
                                provider: 'openrouter',
                                baseUrl: draft.omniRoute.baseUrl.trim() || null,
                                apiKey: draft.omniRoute.apiKey.trim() || null,
                                credentialRef: draft.omniRoute.credentialRef ?? null,
                                authMode:
                                  draft.omniRoute.credentialRef && !draft.omniRoute.apiKey.trim()
                                    ? 'oauth'
                                    : 'apiKey',
                              });
                              return Array.isArray(response?.models) ? response.models : [];
                            }}
                          />
                        </div>
                      )}
                      {draft.omniRoute.provider === 'kilo' && (
                        <div className="pt-1.5">
                          <ProviderModelChips
                            groupLabel="Kilo free models"
                            title="Free models"
                            suggestions={KILO_FREE_SUGGESTIONS}
                            selected={draft.omniRoute.model}
                            disabled={isSaving}
                            onSelect={(modelId) =>
                              patchNested('omniRoute', { ...draft.omniRoute, model: modelId })
                            }
                            loadModels={async () => {
                              const response = await providerListModels({
                                provider: 'kilo',
                                baseUrl: draft.omniRoute.baseUrl.trim() || null,
                                apiKey: draft.omniRoute.apiKey.trim() || null,
                                credentialRef: draft.omniRoute.credentialRef ?? null,
                                authMode:
                                  draft.omniRoute.credentialRef && !draft.omniRoute.apiKey.trim()
                                    ? 'oauth'
                                    : 'apiKey',
                              });
                              return Array.isArray(response?.models) ? response.models : [];
                            }}
                            filterLive={(model) => isKiloFreeModel(model.id)}
                          />
                        </div>
                      )}
                      {draft.omniRoute.provider === 'openai' && (
                        <div className="pt-1.5">
                          <ProviderModelChips
                            groupLabel="ChatGPT model suggestions"
                            title="Model suggestions"
                            suggestions={OPENAI_CHATGPT_SUGGESTIONS}
                            selected={draft.omniRoute.model}
                            disabled={isSaving}
                            onSelect={(modelId) =>
                              patchNested('omniRoute', { ...draft.omniRoute, model: modelId })
                            }
                          />
                        </div>
                      )}
                    </div>
                  </div>
                  )}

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
                      hint="Prepends the profile below to every AI request."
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
                      hint="Context for the model when injection is on."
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
                      toast.dismissKey('settings-save-error');
                      setIsDirty(true);
                      setDraft(updater);
                    }}
                  />
                </div>
                <WebSearchMcpSettings />
                <ResearchSettings
                  searxngUrl={draft.researchSearxngUrl ?? ''}
                  onSearxngUrl={(researchSearxngUrl) => {
                    if (savingRef.current) return;
                    setJustSaved(false);
                    toast.dismissKey('settings-save-error');
                    setIsDirty(true);
                    setDraft((previous) => ({ ...previous, researchSearxngUrl }));
                  }}
                />
              </div>
            )}

            {/* ------------------------ Appearance ----------------------- */}
            {section === 'appearance' && (
              <div>
                <SectionTitle hint="Visual style, colors and startup layout.">
                  Appearance
                </SectionTitle>
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  {/* ---- Style Archetype Selector ---- */}
                  <div className="py-3.5 border-b border-slate-800/60">
                    <div className="settings-archetype-row flex items-start justify-between gap-4">
                      <div className="min-w-0">
                        <div className="text-[13px] font-medium text-slate-300">Style Archetype</div>
                        <div className="text-xs text-slate-500 mt-0.5 leading-relaxed">
                          Visual design language.
                        </div>
                      </div>
                      <div className="shrink-0 flex flex-col gap-2">
                        {([
                          {
                            value: 'industrial' as const,
                            label: 'Industrial Precision',
                            sub: 'Square corners, opaque panels.',
                          },
                          {
                            value: 'gloss' as const,
                            label: 'Liquid Gloss',
                            sub: 'Rounded corners, translucent glass.',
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
                            Full: live refraction. Balanced: no control blur. Off: no blur.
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
                          Pure Black uses a true OLED #000 canvas.
                        </div>
                      </div>
                      <Segmented
                        themeStyle={draft.appearance.themeStyle}
                        ariaLabel="Color Scheme"
                        options={[
                          { value: 'light', label: 'Light' },
                          { value: 'dark', label: 'Dark' },
                          { value: 'pure-black', label: 'Pure Black' },
                        ]}
                        value={colorSchemeValue}
                        onChange={(v) =>
                          patchNested('appearance', {
                            ...draft.appearance,
                            themeMode: v === 'light' ? 'light' : 'dark',
                            darkVariant: v === 'pure-black' ? 'pure-black' : 'default',
                          })
                        }
                      />
                    </div>
                  </div>

                  {/* ---- Typography (bundled + custom fonts) ---- */}
                  <div className="py-3.5 border-b border-slate-800/60" data-settings-typography>
                    <div className="settings-typography__head">
                      <div className="min-w-0">
                        <div className="text-[13px] font-medium text-slate-300">Typography</div>
                        <div className="text-xs text-slate-500 mt-0.5 leading-relaxed">
                          App interface, note editor and code fonts. Add your own .ttf, .otf or .woff2.
                        </div>
                      </div>
                      <button
                        type="button"
                        className="settings-font-upload"
                        aria-label="Upload font (.ttf, .otf, .woff2)"
                        disabled={importingFont}
                        onClick={() => void handleImportCustomFont()}
                      >
                        <Upload size={14} aria-hidden="true" />
                        <span>{importingFont ? 'Importing…' : 'Upload font (.ttf, .otf, .woff2)'}</span>
                      </button>
                    </div>
                    <div className="settings-typography__grid mt-3">
                      <FontSelect
                        id="settings-ui-font"
                        label="App UI font"
                        value={draft.appearance.uiFont || 'theme-default'}
                        onChange={(v) =>
                          patchNested('appearance', { ...draft.appearance, uiFont: v })
                        }
                        bundled={uiFontOptions.bundled}
                        custom={uiFontOptions.custom}
                      />
                      <FontSelect
                        id="settings-editor-font"
                        label="Editor / Note font"
                        value={draft.appearance.editorFont || 'match-ui'}
                        onChange={(v) =>
                          patchNested('appearance', {
                            ...draft.appearance,
                            editorFont: v === 'match-ui' ? '' : v,
                          })
                        }
                        bundled={editorFontOptions.bundled}
                        custom={editorFontOptions.custom}
                      />
                      <FontSelect
                        id="settings-mono-font"
                        label="Code / Monospace font"
                        value={draft.appearance.monoFont || 'jetbrains-mono'}
                        onChange={(v) =>
                          patchNested('appearance', { ...draft.appearance, monoFont: v })
                        }
                        bundled={monoFontOptions.bundled}
                        custom={monoFontOptions.custom}
                      />
                    </div>
                    <div className="settings-font-preview mt-3" aria-label="Font preview" role="group">
                      <strong
                        style={{
                          fontFamily:
                            resolveFontStack(draft.appearance.uiFont, 'ui', customFonts) ??
                            'var(--font-heading)',
                        }}
                      >
                        Prism · Notes, connected
                      </strong>
                      <p
                        style={{
                          fontFamily:
                            resolveFontStack(draft.appearance.editorFont, 'editor', customFonts) ??
                            'var(--font-editor, var(--font-sans))',
                        }}
                      >
                        A calm reading rhythm for every note, draft and idea.
                      </p>
                      <code
                        style={{
                          fontFamily:
                            resolveFontStack(draft.appearance.monoFont, 'mono', customFonts) ??
                            'var(--font-mono)',
                        }}
                      >
                        const model = 'qwen3.5-9b';
                      </code>
                    </div>
                    {customFonts.length > 0 && (
                      <ul className="settings-custom-fonts mt-3" aria-label="Custom fonts">
                        {customFonts.map((font) => (
                          <li key={font.id}>
                            <span
                              className="settings-custom-fonts__name"
                              style={{ fontFamily: customFontStack(font.family, 'ui') }}
                            >
                              {font.family}
                            </span>
                            <small>
                              {font.format.toUpperCase()} ·{' '}
                              {Math.max(1, Math.round(font.sizeBytes / 1024))} KB
                            </small>
                            <button
                              type="button"
                              className="settings-custom-fonts__delete"
                              aria-label={`Delete ${font.family}`}
                              title={`Delete ${font.family}`}
                              onClick={() => void handleDeleteCustomFont(font)}
                            >
                              <Trash2 size={13} aria-hidden="true" />
                              <span>Delete</span>
                            </button>
                          </li>
                        ))}
                      </ul>
                    )}
                    {fontError && (
                      <p className="settings-font-message is-error" role="alert">
                        {fontError}
                      </p>
                    )}
                    {fontNotice && (
                      <p className="settings-font-message" role="status">
                        {fontNotice}
                      </p>
                    )}
                  </div>

                  <Field label="Startup view" hint="Layout on launch.">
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
                  <Field label="Show LinkHub by default" hint="Docked link suggestions under the editor.">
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
                  <Field label="Accent color" hint="Brand accent for buttons, links and highlights.">
                    <AccentColorControl
                      value={draft.appearance.accentColor}
                      onChange={(accentColor) =>
                        patchNested('appearance', { ...draft.appearance, accentColor })
                      }
                    />
                  </Field>
                  <Field
                    label="Hover glow color"
                    hint="Underglow behind hovered buttons and sliders."
                  >
                    <AccentColorControl
                      value={draft.appearance.hoverGlowColor}
                      onChange={(hoverGlowColor) =>
                        patchNested('appearance', { ...draft.appearance, hoverGlowColor })
                      }
                    />
                  </Field>
                  {/* Liquid Gloss opacity slider — only shown when the gloss archetype is active */}
                  {draft.appearance.themeStyle === 'gloss' && (
                    <Field
                      label="Glass opaqueness"
                      hint="Text surfaces stay at 70% or higher."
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
                  <Field label="App backdrop" hint="Shows around panels and on empty screens. Rests when you stop moving the mouse.">
                    <Segmented
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="App backdrop"
                      options={[
                        { value: 'none', label: 'None' },
                        { value: 'prism', label: 'Prism light' },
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
                    hint="Logo in the sidebar, title bar and splash."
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

            {/* --------------------------- Graph -------------------------- */}
            {section === 'graph' && (
              <div>
                <SectionTitle hint="3D style, motion and colors.">
                  Graph
                </SectionTitle>
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <Field label="Default graph mode" hint="2D is lighter; 3D stays available in Graph.">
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
                  <Field label="Graph backdrop" hint="Behind the 2D and 3D graphs. Rests when you stop moving the mouse.">
                    <Segmented
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Graph backdrop"
                      options={[
                        { value: 'none', label: 'None' },
                        { value: 'match', label: 'Match app' },
                        { value: 'prism', label: 'Prism light' },
                        { value: 'solar-system', label: 'Solar' },
                        { value: 'stars', label: 'Stars' },
                        { value: 'clouds', label: 'Clouds' },
                      ]}
                      value={draft.appearance.graphBackdrop ?? 'prism'}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          graphBackdrop: v as AppSettings['appearance']['graphBackdrop'],
                        })
                      }
                    />
                  </Field>
                  <Field label="3D Graph Style" hint="Regular force graph, living brain, or Neural View point cloud.">
                    <Segmented
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="3D Graph Style"
                      options={[
                        { value: 'regular', label: 'Regular' },
                        { value: 'brain', label: 'Brain' },
                        { value: 'neural', label: 'Neural' },
                      ]}
                      value={
                        draft.appearance.graph3dStyle === 'brain'
                          ? 'brain'
                          : draft.appearance.graph3dStyle === 'neural'
                            ? 'neural'
                            : 'regular'
                      }
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          graph3dStyle: v === 'brain' ? 'brain' : v === 'neural' ? 'neural' : 'regular',
                        })
                      }
                    />
                  </Field>
                  {draft.appearance.graph3dStyle === 'neural' && (
                    <>
                      <Field label="Neural Palette" hint="Folder color palette for the point cloud.">
                        <Segmented
                          themeStyle={draft.appearance.themeStyle}
                          ariaLabel="Neural Palette"
                          options={[
                            { value: 'prism-cyan', label: 'Prism' },
                            { value: 'synapse-violet', label: 'Synapse' },
                            { value: 'emerald', label: 'Emerald' },
                            { value: 'solar-amber', label: 'Solar' },
                            { value: 'monochrome', label: 'Mono' },
                          ]}
                          value={draft.appearance.neuralPalette ?? 'prism-cyan'}
                          onChange={(v) =>
                            patchNested('appearance', {
                              ...draft.appearance,
                              neuralPalette: v as AppSettings['appearance']['neuralPalette'],
                            })
                          }
                        />
                      </Field>
                      <Field label="Neural glow" hint="Adds a soft luminous halo around points.">
                        <Toggle
                          themeStyle={draft.appearance.themeStyle}
                          ariaLabel="Neural glow"
                          checked={draft.appearance.neuralGlow ?? false}
                          onChange={(v) =>
                            patchNested('appearance', {
                              ...draft.appearance,
                              neuralGlow: v,
                            })
                          }
                        />
                      </Field>
                      <Field
                        label="Neural block satellites"
                        hint="Show embedding blocks orbiting their parent notes."
                      >
                        <Toggle
                          themeStyle={draft.appearance.themeStyle}
                          ariaLabel="Neural block satellites"
                          checked={draft.appearance.neuralShowBlocks ?? false}
                          onChange={(v) =>
                            patchNested('appearance', {
                              ...draft.appearance,
                              neuralShowBlocks: v,
                            })
                          }
                        />
                      </Field>
                    </>
                  )}
                  {draft.appearance.graph3dStyle === 'brain' && (
                    <Field label="Brain Display" hint="Living particles or note nodes.">
                      <Segmented
                        themeStyle={draft.appearance.themeStyle}
                        ariaLabel="Brain Display"
                        options={[
                          { value: 'living', label: 'Living Brain' },
                          { value: 'nodes', label: 'Note Nodes' },
                        ]}
                        value={draft.appearance.brainDisplay === 'nodes' ? 'nodes' : 'living'}
                        onChange={(v) =>
                          patchNested('appearance', {
                            ...draft.appearance,
                            brainDisplay: v === 'nodes' ? 'nodes' : 'living',
                          })
                        }
                      />
                    </Field>
                  )}
                  {draft.appearance.graph3dStyle === 'brain' && (
                    <Field
                      label="Brain node & link size"
                      hint="Scales note nodes and proportionally thickens connecting synaptic link lines."
                    >
                      <RangeField
                        label="Brain node & link size"
                        value={clampBrainNodeSize(draft.appearance.brainNodeSize ?? 1)}
                        onChange={(v) =>
                          patchNested('appearance', {
                            ...draft.appearance,
                            brainNodeSize: clampBrainNodeSize(v),
                          })
                        }
                        min={0.35}
                        max={2.5}
                        step={0.05}
                        format={(v) => `${Math.round(v * 100)}%`}
                        disabled={isSaving}
                        themeStyle={draft.appearance.themeStyle}
                      />
                    </Field>
                  )}
                  <Field
                    label="Bioluminescence"
                    hint="Subtle bloom and luminous glow in Regular 3D and Brain graphs."
                  >
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Bioluminescence"
                      checked={draft.appearance.graphBioluminescence ?? true}
                      onChange={(v) =>
                        patchNested('appearance', {
                          ...draft.appearance,
                          graphBioluminescence: v,
                        })
                      }
                    />
                  </Field>
                  <Field label="Graph background pattern" hint="Backdrop behind the graph.">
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
                  <Field label="Label quality" hint="High renders crisp 3D labels at higher DPI.">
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
                  <Field label="Auto-rotate 3D graph on load" hint="Orbits the camera when the graph opens.">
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
                  <Field label="Graph node color" hint="Base color for graph nodes.">
                    <AccentColorControl
                      value={draft.appearance.graphNodeColor}
                      onChange={(graphNodeColor) =>
                        patchNested('appearance', { ...draft.appearance, graphNodeColor })
                      }
                    />
                  </Field>
                </div>
              </div>
            )}

            {/* -------------------------- Editor ------------------------- */}
            {section === 'editor' && (
              <div>
                <SectionTitle hint="Typing, rendering and search defaults.">
                  Editor
                </SectionTitle>
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <Field label="Default editor mode">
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
                  <Field label="Autosave debounce" hint="Pause after typing before saving.">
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
                  <Field label="Full-render line threshold" hint="Notes above this use windowed preview rendering.">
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
                  <Field label="Find-in-note debounce" hint="Delay before rescanning while typing in Find.">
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
                <SectionTitle hint="Semantic linking, embeddings and graph persistence.">
                  Linking & Search
                </SectionTitle>
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <Field label="Auto-link on save">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Auto-link on save"
                      checked={draft.linking.autoLinkOnSave}
                      onChange={(v) => patchNested('linking', { ...draft.linking, autoLinkOnSave: v })}
                    />
                  </Field>
                  <Field
                    label="Similarity threshold"
                    hint="Minimum cosine similarity (0–1) for a semantic match."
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
                  <Field label="Embedding debounce" hint="Pause after saving before re-embedding.">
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
                  <Field label="Backfill embeddings on vault open" hint="Embed notes without embeddings when a vault opens.">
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
                  >
                    <NumberField
                      label="Embedding threads"
                      value={draft.linking.embeddingThreads}
                      onChange={(v) =>
                        patchNested('linking', { ...draft.linking, embeddingThreads: v })
                      }
                      min={1}
                      max={8}
                      suffix="threads"
                    />
                  </Field>
                  <Field label="Embedding batch size" hint="Notes per inference pass during backfill.">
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
                  <Field label="Persist node positions" hint="Remember dragged node positions between sessions.">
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
                <SectionTitle hint="Background services and retention.">
                  System
                </SectionTitle>
                <div className="rounded-xl border border-slate-800 bg-slate-900/40 p-5">
                  <Field label="Watch the vault" hint="React to external file changes.">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Watch the vault"
                      checked={draft.system.watchVault}
                      onChange={(v) => patchNested('system', { ...draft.system, watchVault: v })}
                    />
                  </Field>
                  <Field label="Sync H1 headings on startup" hint="Match each note's H1 to its filename.">
                    <Toggle
                      themeStyle={draft.appearance.themeStyle}
                      ariaLabel="Sync H1 headings on startup"
                      checked={draft.system.syncH1OnStartup}
                      onChange={(v) => patchNested('system', { ...draft.system, syncH1OnStartup: v })}
                    />
                  </Field>
                  <Field
                    label="Version history retention"
                    hint="Delete history older than this many days (0 = no age limit). Older versions are thinned out to save space."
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
                  <div className="settings-workers-group" data-settings-workers="">
                    <div className="settings-workers-group__head">
                      <h4>Background Task Workers</h4>
                      <p>Quick materials run alongside slow tasks like Podcasts.</p>
                    </div>
                    <Field label="Min workers" hint="Always-available workers for study tasks (1–8).">
                      <NumberField
                        label="Min workers"
                        value={draft.study?.minWorkers ?? 1}
                        onChange={(v) => {
                          const minWorkers = Math.min(8, Math.max(1, Math.round(v)));
                          const maxWorkers = Math.min(8, Math.max(minWorkers, draft.study?.maxWorkers ?? 4));
                          patchNested('study', { minWorkers, maxWorkers });
                        }}
                        min={1}
                        max={8}
                        suffix="workers"
                      />
                    </Field>
                    <Field label="Max workers" hint="Upper limit for concurrent study tasks (1–8).">
                      <NumberField
                        label="Max workers"
                        value={draft.study?.maxWorkers ?? 4}
                        onChange={(v) => {
                          const minWorkers = Math.min(8, Math.max(1, draft.study?.minWorkers ?? 1));
                          const maxWorkers = Math.min(8, Math.max(minWorkers, Math.round(v)));
                          patchNested('study', { minWorkers, maxWorkers });
                        }}
                        min={1}
                        max={8}
                        suffix="workers"
                      />
                    </Field>
                  </div>
                  <Field
                    label="Refresh app"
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

        {/* Footer */}
        <div className="settings-savebar shrink-0 px-8 py-4 border-t border-slate-900 bg-slate-950/60 flex items-center justify-end">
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
              title="Save the changes and close settings"
            >
              Save and close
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
                  <Save className="w-4 h-4" filled /> Save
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
                Save and close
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
