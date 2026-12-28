import React, { forwardRef } from 'react';
import type { IconComponent } from '@icons-d2/react/create-icon';
import { useThemeArchetype } from '../../hooks/useThemeArchetype';
import { iconMap, type IconDefinition, type IconName } from './iconMap';

export type { IconName } from './iconMap';

export interface IconProps
  extends Omit<React.SVGProps<SVGSVGElement>, 'color' | 'ref'> {
  /** Width and height. Defaults to 16; Tailwind `w-* h-*` classes still win. */
  size?: number | string;
  /** Emphasised/active state: Solar Bold in Gloss, Pixelarticons Solid in Industrial. */
  filled?: boolean;
  strokeWidth?: number | string;
  color?: string;
  /** Accessible name. Without it (or an aria-label) the icon is decorative. */
  title?: string;
  'aria-hidden'?: boolean | 'true' | 'false';
}

function createThemedIcon<K extends IconName>(
  name: K,
  definition: IconDefinition,
): React.ForwardRefExoticComponent<IconProps & React.RefAttributes<SVGSVGElement>> {
  const Icon = forwardRef<SVGSVGElement, IconProps>(function ThemedIcon(
    {
      size = 16,
      className,
      filled = false,
      strokeWidth,
      color,
      title,
      style,
      ...rest
    },
    ref,
  ) {
    const archetype = useThemeArchetype();
    const gloss = archetype === 'gloss';

    let Glyph: IconComponent;
    let mirror = false;

    if (gloss) {
      Glyph = filled ? definition.solar.bold : definition.solar.linear;
      mirror = definition.solar.mirror === true;
    } else {
      const pixelart = definition.pixelart;
      // Resting chrome uses the Sharp cut when the pack ships one, otherwise
      // Regular. Solid cuts are only used for filled/active states.
      const resting = pixelart.sharp ?? pixelart.regular;
      Glyph = (filled && pixelart.solid) || resting;
    }

    const mergedStyle = mirror
      ? {
          ...style,
          transform: style?.transform
            ? `${style.transform} scaleX(-1)`
            : 'scaleX(-1)',
        }
      : style;

    return (
      <Glyph
        {...rest}
        ref={ref}
        size={size}
        className={className}
        color={color}
        strokeWidth={strokeWidth}
        title={title}
        style={mergedStyle}
        shapeRendering={gloss ? undefined : 'crispEdges'}
        data-icon-pack={gloss ? 'solar' : 'pixelart'}
        data-icon-name={name}
      />
    );
  });

  Icon.displayName = `${name}Icon`;
  return Icon;
}

const definitions = iconMap as Record<IconName, IconDefinition>;

export const Activity = createThemedIcon('Activity', definitions.Activity);
export const AlertCircle = createThemedIcon('AlertCircle', definitions.AlertCircle);
export const AlertTriangle = createThemedIcon('AlertTriangle', definitions.AlertTriangle);
export const Anchor = createThemedIcon('Anchor', definitions.Anchor);
export const Pin = createThemedIcon('Pin', definitions.Pin);
export const ArrowDown = createThemedIcon('ArrowDown', definitions.ArrowDown);
export const ArrowLeft = createThemedIcon('ArrowLeft', definitions.ArrowLeft);
export const ArrowRight = createThemedIcon('ArrowRight', definitions.ArrowRight);
export const ArrowUp = createThemedIcon('ArrowUp', definitions.ArrowUp);
export const BookMarked = createThemedIcon('BookMarked', definitions.BookMarked);
export const BookOpen = createThemedIcon('BookOpen', definitions.BookOpen);
export const Box = createThemedIcon('Box', definitions.Box);
export const Calendar = createThemedIcon('Calendar', definitions.Calendar);
export const Check = createThemedIcon('Check', definitions.Check);
export const CheckCircle2 = createThemedIcon('CheckCircle2', definitions.CheckCircle2);
export const ChevronDown = createThemedIcon('ChevronDown', definitions.ChevronDown);
export const ChevronLeft = createThemedIcon('ChevronLeft', definitions.ChevronLeft);
export const ChevronRight = createThemedIcon('ChevronRight', definitions.ChevronRight);
export const ChevronUp = createThemedIcon('ChevronUp', definitions.ChevronUp);
export const ClipboardPaste = createThemedIcon('ClipboardPaste', definitions.ClipboardPaste);
export const Columns2 = createThemedIcon('Columns2', definitions.Columns2);
export const Columns3 = createThemedIcon('Columns3', definitions.Columns3);
export const Copy = createThemedIcon('Copy', definitions.Copy);
export const CornerDownLeft = createThemedIcon('CornerDownLeft', definitions.CornerDownLeft);
export const Cpu = createThemedIcon('Cpu', definitions.Cpu);
export const Download = createThemedIcon('Download', definitions.Download);
export const Edit2 = createThemedIcon('Edit2', definitions.Edit2);
export const Edit3 = createThemedIcon('Edit3', definitions.Edit3);
export const ExternalLink = createThemedIcon('ExternalLink', definitions.ExternalLink);
export const Eye = createThemedIcon('Eye', definitions.Eye);
export const EyeOff = createThemedIcon('EyeOff', definitions.EyeOff);
export const File = createThemedIcon('File', definitions.File);
export const FilePlus = createThemedIcon('FilePlus', definitions.FilePlus);
export const FileSearch = createThemedIcon('FileSearch', definitions.FileSearch);
export const FileText = createThemedIcon('FileText', definitions.FileText);
export const Folder = createThemedIcon('Folder', definitions.Folder);
export const FolderMinus = createThemedIcon('FolderMinus', definitions.FolderMinus);
export const FolderOpen = createThemedIcon('FolderOpen', definitions.FolderOpen);
export const FolderPlus = createThemedIcon('FolderPlus', definitions.FolderPlus);
export const Gauge = createThemedIcon('Gauge', definitions.Gauge);
export const Globe = createThemedIcon('Globe', definitions.Globe);
export const Grid2X2 = createThemedIcon('Grid2X2', definitions.Grid2X2);
export const Hash = createThemedIcon('Hash', definitions.Hash);
export const Headphones = createThemedIcon('Headphones', definitions.Headphones);
export const Highlighter = createThemedIcon('Highlighter', definitions.Highlighter);
export const History = createThemedIcon('History', definitions.History);
export const Home = createThemedIcon('Home', definitions.Home);
export const ImagePlus = createThemedIcon('ImagePlus', definitions.ImagePlus);
export const Info = createThemedIcon('Info', definitions.Info);
export const Layers = createThemedIcon('Layers', definitions.Layers);
export const Link2 = createThemedIcon('Link2', definitions.Link2);
export const ListChecks = createThemedIcon('ListChecks', definitions.ListChecks);
export const Loader2 = createThemedIcon('Loader2', definitions.Loader2);
export const Maximize2 = createThemedIcon('Maximize2', definitions.Maximize2);
export const MessageCircle = createThemedIcon('MessageCircle', definitions.MessageCircle);
export const MessageSquare = createThemedIcon('MessageSquare', definitions.MessageSquare);
export const MessageSquarePlus = createThemedIcon('MessageSquarePlus', definitions.MessageSquarePlus);
export const Minimize2 = createThemedIcon('Minimize2', definitions.Minimize2);
export const Minus = createThemedIcon('Minus', definitions.Minus);
export const MoreHorizontal = createThemedIcon('MoreHorizontal', definitions.MoreHorizontal);
export const Network = createThemedIcon('Network', definitions.Network);
export const Orbit = createThemedIcon('Orbit', definitions.Orbit);
export const Palette = createThemedIcon('Palette', definitions.Palette);
export const PanelLeftClose = createThemedIcon('PanelLeftClose', definitions.PanelLeftClose);
export const PanelLeftOpen = createThemedIcon('PanelLeftOpen', definitions.PanelLeftOpen);
export const PanelRightClose = createThemedIcon('PanelRightClose', definitions.PanelRightClose);
export const PanelRightOpen = createThemedIcon('PanelRightOpen', definitions.PanelRightOpen);
export const Paperclip = createThemedIcon('Paperclip', definitions.Paperclip);
export const PenLine = createThemedIcon('PenLine', definitions.PenLine);
export const Pencil = createThemedIcon('Pencil', definitions.Pencil);
export const Play = createThemedIcon('Play', definitions.Play);
export const Plus = createThemedIcon('Plus', definitions.Plus);
export const Presentation = createThemedIcon('Presentation', definitions.Presentation);
export const Redo2 = createThemedIcon('Redo2', definitions.Redo2);
export const RefreshCw = createThemedIcon('RefreshCw', definitions.RefreshCw);
export const RotateCcw = createThemedIcon('RotateCcw', definitions.RotateCcw);
export const RotateClockwise = createThemedIcon('RotateClockwise', definitions.RotateClockwise);
export const RotateCw = createThemedIcon('RotateCw', definitions.RotateCw);
export const Route = createThemedIcon('Route', definitions.Route);
export const Rows2 = createThemedIcon('Rows2', definitions.Rows2);
export const Save = createThemedIcon('Save', definitions.Save);
export const ScanSearch = createThemedIcon('ScanSearch', definitions.ScanSearch);
export const Scissors = createThemedIcon('Scissors', definitions.Scissors);
export const Search = createThemedIcon('Search', definitions.Search);
export const Settings = createThemedIcon('Settings', definitions.Settings);
export const Settings2 = createThemedIcon('Settings2', definitions.Settings2);
export const ShieldCheck = createThemedIcon('ShieldCheck', definitions.ShieldCheck);
export const SlidersHorizontal = createThemedIcon('SlidersHorizontal', definitions.SlidersHorizontal);
export const Sparkles = createThemedIcon('Sparkles', definitions.Sparkles);
export const SplitSquareVertical = createThemedIcon('SplitSquareVertical', definitions.SplitSquareVertical);
export const Square = createThemedIcon('Square', definitions.Square);
export const Table2 = createThemedIcon('Table2', definitions.Table2);
export const Tags = createThemedIcon('Tags', definitions.Tags);
export const Telescope = createThemedIcon('Telescope', definitions.Telescope);
export const Terminal = createThemedIcon('Terminal', definitions.Terminal);
export const TerminalSquare = createThemedIcon('TerminalSquare', definitions.TerminalSquare);
export const TextQuote = createThemedIcon('TextQuote', definitions.TextQuote);
export const Trash2 = createThemedIcon('Trash2', definitions.Trash2);
export const Type = createThemedIcon('Type', definitions.Type);
export const Undo2 = createThemedIcon('Undo2', definitions.Undo2);
export const Unlink = createThemedIcon('Unlink', definitions.Unlink);
export const Upload = createThemedIcon('Upload', definitions.Upload);
export const Wand2 = createThemedIcon('Wand2', definitions.Wand2);
export const Wrench = createThemedIcon('Wrench', definitions.Wrench);
export const X = createThemedIcon('X', definitions.X);
export const Zap = createThemedIcon('Zap', definitions.Zap);
export const ZoomIn = createThemedIcon('ZoomIn', definitions.ZoomIn);
export const ZoomOut = createThemedIcon('ZoomOut', definitions.ZoomOut);
