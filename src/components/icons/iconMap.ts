/**
 * Prism's theme-aware icon map.
 *
 * Every icon is imported through its own tree-shakeable subpath so Vite only
 * bundles the glyphs Prism actually renders (never the full 14,200-icon sets).
 *
 * - Liquid Gloss (`theme-gloss`): Solar Linear at rest, Solar Bold when filled.
 * - Industrial Precision (`theme-industrial`): Pixelarticons Regular/Sharp at
 *   rest, Pixelarticons Solid when filled.
 */
import type { IconComponent } from '@icons-d2/react/create-icon';

import Pulse2Linear from '@icons-d2/react/icons/pulse-2-linear';
import Pulse2Bold from '@icons-d2/react/icons/pulse-2-bold';
import DangerCircleLinear from '@icons-d2/react/icons/danger-circle-linear';
import DangerCircleBold from '@icons-d2/react/icons/danger-circle-bold';
import DangerTriangleLinear from '@icons-d2/react/icons/danger-triangle-linear';
import DangerTriangleBold from '@icons-d2/react/icons/danger-triangle-bold';
import PinLinear from '@icons-d2/react/icons/pin-linear';
import PinBold from '@icons-d2/react/icons/pin-bold';
import ArrowDownLinear from '@icons-d2/react/icons/arrow-down-linear';
import ArrowDownBold from '@icons-d2/react/icons/arrow-down-bold';
import ArrowLeftLinear from '@icons-d2/react/icons/arrow-left-linear';
import ArrowLeftBold from '@icons-d2/react/icons/arrow-left-bold';
import ArrowRightLinear from '@icons-d2/react/icons/arrow-right-linear';
import ArrowRightBold from '@icons-d2/react/icons/arrow-right-bold';
import ArrowUpLinear from '@icons-d2/react/icons/arrow-up-linear';
import ArrowUpBold from '@icons-d2/react/icons/arrow-up-bold';
import BookBookmarkLinear from '@icons-d2/react/icons/book-bookmark-linear';
import BookBookmarkBold from '@icons-d2/react/icons/book-bookmark-bold';
import Notebook2Linear from '@icons-d2/react/icons/notebook-2-linear';
import Notebook2Bold from '@icons-d2/react/icons/notebook-2-bold';
import BoxLinear from '@icons-d2/react/icons/box-linear';
import BoxBold from '@icons-d2/react/icons/box-bold';
import CalendarLinear from '@icons-d2/react/icons/calendar-linear';
import CalendarBold from '@icons-d2/react/icons/calendar-bold';
import CheckLinear from '@icons-d2/react/icons/check-linear';
import CheckBold from '@icons-d2/react/icons/check-bold';
import CheckCircleLinear from '@icons-d2/react/icons/check-circle-linear';
import CheckCircleBold from '@icons-d2/react/icons/check-circle-bold';
import AltArrowDownLinear from '@icons-d2/react/icons/alt-arrow-down-linear';
import AltArrowDownBold from '@icons-d2/react/icons/alt-arrow-down-bold';
import AltArrowLeftLinear from '@icons-d2/react/icons/alt-arrow-left-linear';
import AltArrowLeftBold from '@icons-d2/react/icons/alt-arrow-left-bold';
import AltArrowRightLinear from '@icons-d2/react/icons/alt-arrow-right-linear';
import AltArrowRightBold from '@icons-d2/react/icons/alt-arrow-right-bold';
import AltArrowUpLinear from '@icons-d2/react/icons/alt-arrow-up-linear';
import AltArrowUpBold from '@icons-d2/react/icons/alt-arrow-up-bold';
import ClipboardPasteLinear from '@icons-d2/react/icons/clipboard-paste-linear';
import ClipboardPasteBold from '@icons-d2/react/icons/clipboard-paste-bold';
import Columns2Linear from '@icons-d2/react/icons/columns-2-linear';
import Columns2Bold from '@icons-d2/react/icons/columns-2-bold';
import Columns3Linear from '@icons-d2/react/icons/columns-3-linear';
import Columns3Bold from '@icons-d2/react/icons/columns-3-bold';
import CopyLinear from '@icons-d2/react/icons/copy-linear';
import CopyBold from '@icons-d2/react/icons/copy-bold';
import ReplyLinear from '@icons-d2/react/icons/reply-linear';
import ReplyBold from '@icons-d2/react/icons/reply-bold';
import CpuLinear from '@icons-d2/react/icons/cpu-linear';
import CpuBold from '@icons-d2/react/icons/cpu-bold';
import DownloadLinear from '@icons-d2/react/icons/download-linear';
import DownloadBold from '@icons-d2/react/icons/download-bold';
import PenLinear from '@icons-d2/react/icons/pen-linear';
import PenBold from '@icons-d2/react/icons/pen-bold';
import Pen2Linear from '@icons-d2/react/icons/pen-2-linear';
import Pen2Bold from '@icons-d2/react/icons/pen-2-bold';
import SquareShareLineLinear from '@icons-d2/react/icons/square-share-line-linear';
import SquareShareLineBold from '@icons-d2/react/icons/square-share-line-bold';
import EyeLinear from '@icons-d2/react/icons/eye-linear';
import EyeBold from '@icons-d2/react/icons/eye-bold';
import EyeClosedLinear from '@icons-d2/react/icons/eye-closed-linear';
import EyeClosedBold from '@icons-d2/react/icons/eye-closed-bold';
import FileLinear from '@icons-d2/react/icons/file-linear';
import FileBold from '@icons-d2/react/icons/file-bold';
import FileAddLinear from '@icons-d2/react/icons/file-add-linear';
import FileAddBold from '@icons-d2/react/icons/file-add-bold';
import FileSearchLinear from '@icons-d2/react/icons/file-search-linear';
import FileSearchBold from '@icons-d2/react/icons/file-search-bold';
import FileTextLinear from '@icons-d2/react/icons/file-text-linear';
import FileTextBold from '@icons-d2/react/icons/file-text-bold';
import FolderLinear from '@icons-d2/react/icons/folder-linear';
import FolderBold from '@icons-d2/react/icons/folder-bold';
import RemoveFolderLinear from '@icons-d2/react/icons/remove-folder-linear';
import RemoveFolderBold from '@icons-d2/react/icons/remove-folder-bold';
import FolderOpenLinear from '@icons-d2/react/icons/folder-open-linear';
import FolderOpenBold from '@icons-d2/react/icons/folder-open-bold';
import AddFolderLinear from '@icons-d2/react/icons/add-folder-linear';
import AddFolderBold from '@icons-d2/react/icons/add-folder-bold';
import SpeedometerMiddleLinear from '@icons-d2/react/icons/speedometer-middle-linear';
import SpeedometerMiddleBold from '@icons-d2/react/icons/speedometer-middle-bold';
import GlobeLinear from '@icons-d2/react/icons/globe-linear';
import GlobeBold from '@icons-d2/react/icons/globe-bold';
import Grid2x2Linear from '@icons-d2/react/icons/grid-2x2-linear';
import Grid2x2Bold from '@icons-d2/react/icons/grid-2x2-bold';
import HashtagLinear from '@icons-d2/react/icons/hashtag-linear';
import HashtagBold from '@icons-d2/react/icons/hashtag-bold';
import HeadphonesRoundLinear from '@icons-d2/react/icons/headphones-round-linear';
import HeadphonesRoundBold from '@icons-d2/react/icons/headphones-round-bold';
import PaintBrushLinear from '@icons-d2/react/icons/paint-brush-linear';
import PaintBrushBold from '@icons-d2/react/icons/paint-brush-bold';
import HistoryLinear from '@icons-d2/react/icons/history-linear';
import HistoryBold from '@icons-d2/react/icons/history-bold';
import HomeLinear from '@icons-d2/react/icons/home-linear';
import HomeBold from '@icons-d2/react/icons/home-bold';
import GalleryAddLinear from '@icons-d2/react/icons/gallery-add-linear';
import GalleryAddBold from '@icons-d2/react/icons/gallery-add-bold';
import InfoCircleLinear from '@icons-d2/react/icons/info-circle-linear';
import InfoCircleBold from '@icons-d2/react/icons/info-circle-bold';
import LayersLinear from '@icons-d2/react/icons/layers-linear';
import LayersBold from '@icons-d2/react/icons/layers-bold';
import LinkLinear from '@icons-d2/react/icons/link-linear';
import LinkBold from '@icons-d2/react/icons/link-bold';
import ChecklistLinear from '@icons-d2/react/icons/checklist-linear';
import ChecklistBold from '@icons-d2/react/icons/checklist-bold';
import LoaderLinear from '@icons-d2/react/icons/loader-linear';
import LoaderBold from '@icons-d2/react/icons/loader-bold';
import MaximizeLinear from '@icons-d2/react/icons/maximize-linear';
import MaximizeBold from '@icons-d2/react/icons/maximize-bold';
import ChatRoundLinear from '@icons-d2/react/icons/chat-round-linear';
import ChatRoundBold from '@icons-d2/react/icons/chat-round-bold';
import ChatSquareLinear from '@icons-d2/react/icons/chat-square-linear';
import ChatSquareBold from '@icons-d2/react/icons/chat-square-bold';
import ChatSquareAddLinear from '@icons-d2/react/icons/chat-square-add-linear';
import ChatSquareAddBold from '@icons-d2/react/icons/chat-square-add-bold';
import MinimizeLinear from '@icons-d2/react/icons/minimize-linear';
import MinimizeBold from '@icons-d2/react/icons/minimize-bold';
import MinusLinear from '@icons-d2/react/icons/minus-linear';
import MinusBold from '@icons-d2/react/icons/minus-bold';
import MenuDotsLinear from '@icons-d2/react/icons/menu-dots-linear';
import MenuDotsBold from '@icons-d2/react/icons/menu-dots-bold';
import StructureLinear from '@icons-d2/react/icons/structure-linear';
import StructureBold from '@icons-d2/react/icons/structure-bold';
import PlanetLinear from '@icons-d2/react/icons/planet-linear';
import PlanetBold from '@icons-d2/react/icons/planet-bold';
import PaletteLinear from '@icons-d2/react/icons/palette-linear';
import PaletteBold from '@icons-d2/react/icons/palette-bold';
import PanelLeftCloseLinear from '@icons-d2/react/icons/panel-left-close-linear';
import PanelLeftCloseBold from '@icons-d2/react/icons/panel-left-close-bold';
import PanelLeftOpenLinear from '@icons-d2/react/icons/panel-left-open-linear';
import PanelLeftOpenBold from '@icons-d2/react/icons/panel-left-open-bold';
import PanelRightCloseLinear from '@icons-d2/react/icons/panel-right-close-linear';
import PanelRightCloseBold from '@icons-d2/react/icons/panel-right-close-bold';
import PanelRightOpenLinear from '@icons-d2/react/icons/panel-right-open-linear';
import PanelRightOpenBold from '@icons-d2/react/icons/panel-right-open-bold';
import PaperclipLinear from '@icons-d2/react/icons/paperclip-linear';
import PaperclipBold from '@icons-d2/react/icons/paperclip-bold';
import PlayLinear from '@icons-d2/react/icons/play-linear';
import PlayBold from '@icons-d2/react/icons/play-bold';
import AddLinear from '@icons-d2/react/icons/add-linear';
import AddBold from '@icons-d2/react/icons/add-bold';
import PresentationGraphLinear from '@icons-d2/react/icons/presentation-graph-linear';
import PresentationGraphBold from '@icons-d2/react/icons/presentation-graph-bold';
import UndoRightLinear from '@icons-d2/react/icons/undo-right-linear';
import UndoRightBold from '@icons-d2/react/icons/undo-right-bold';
import RefreshLinear from '@icons-d2/react/icons/refresh-linear';
import RefreshBold from '@icons-d2/react/icons/refresh-bold';
import RestartLinear from '@icons-d2/react/icons/restart-linear';
import RestartBold from '@icons-d2/react/icons/restart-bold';
import RouteLinear from '@icons-d2/react/icons/route-linear';
import RouteBold from '@icons-d2/react/icons/route-bold';
import Rows2Linear from '@icons-d2/react/icons/rows-2-linear';
import Rows2Bold from '@icons-d2/react/icons/rows-2-bold';
import DisketteLinear from '@icons-d2/react/icons/diskette-linear';
import DisketteBold from '@icons-d2/react/icons/diskette-bold';
import ObjectScanLinear from '@icons-d2/react/icons/object-scan-linear';
import ObjectScanBold from '@icons-d2/react/icons/object-scan-bold';
import ScissorsLinear from '@icons-d2/react/icons/scissors-linear';
import ScissorsBold from '@icons-d2/react/icons/scissors-bold';
import MagnifierLinear from '@icons-d2/react/icons/magnifier-linear';
import MagnifierBold from '@icons-d2/react/icons/magnifier-bold';
import SettingsLinear from '@icons-d2/react/icons/settings-linear';
import SettingsBold from '@icons-d2/react/icons/settings-bold';
import Tuning2Linear from '@icons-d2/react/icons/tuning-2-linear';
import Tuning2Bold from '@icons-d2/react/icons/tuning-2-bold';
import ShieldCheckLinear from '@icons-d2/react/icons/shield-check-linear';
import ShieldCheckBold from '@icons-d2/react/icons/shield-check-bold';
import Tuning4Linear from '@icons-d2/react/icons/tuning-4-linear';
import Tuning4Bold from '@icons-d2/react/icons/tuning-4-bold';
import StarsLinear from '@icons-d2/react/icons/stars-linear';
import StarsBold from '@icons-d2/react/icons/stars-bold';
import StopLinear from '@icons-d2/react/icons/stop-linear';
import StopBold from '@icons-d2/react/icons/stop-bold';
import TableLinear from '@icons-d2/react/icons/table-linear';
import TableBold from '@icons-d2/react/icons/table-bold';
import TagLinear from '@icons-d2/react/icons/tag-linear';
import TagBold from '@icons-d2/react/icons/tag-bold';
import TelescopeLinear from '@icons-d2/react/icons/telescope-linear';
import TelescopeBold from '@icons-d2/react/icons/telescope-bold';
import ProgrammingLinear from '@icons-d2/react/icons/programming-linear';
import ProgrammingBold from '@icons-d2/react/icons/programming-bold';
import QuoteLinear from '@icons-d2/react/icons/quote-linear';
import QuoteBold from '@icons-d2/react/icons/quote-bold';
import TrashBinTrashLinear from '@icons-d2/react/icons/trash-bin-trash-linear';
import TrashBinTrashBold from '@icons-d2/react/icons/trash-bin-trash-bold';
import TextFormatLinear from '@icons-d2/react/icons/text-format-linear';
import TextFormatBold from '@icons-d2/react/icons/text-format-bold';
import UndoLeftLinear from '@icons-d2/react/icons/undo-left-linear';
import UndoLeftBold from '@icons-d2/react/icons/undo-left-bold';
import UnlinkLinear from '@icons-d2/react/icons/unlink-linear';
import UnlinkBold from '@icons-d2/react/icons/unlink-bold';
import UploadLinear from '@icons-d2/react/icons/upload-linear';
import UploadBold from '@icons-d2/react/icons/upload-bold';
import MagicWand3Linear from '@icons-d2/react/icons/magic-wand-3-linear';
import MagicWand3Bold from '@icons-d2/react/icons/magic-wand-3-bold';
import ToolboxLinear from '@icons-d2/react/icons/toolbox-linear';
import ToolboxBold from '@icons-d2/react/icons/toolbox-bold';
import CloseLinear from '@icons-d2/react/icons/close-linear';
import CloseBold from '@icons-d2/react/icons/close-bold';
import BoltLinear from '@icons-d2/react/icons/bolt-linear';
import BoltBold from '@icons-d2/react/icons/bolt-bold';
import MagnifierZoomInLinear from '@icons-d2/react/icons/magnifier-zoom-in-linear';
import MagnifierZoomInBold from '@icons-d2/react/icons/magnifier-zoom-in-bold';
import MagnifierZoomOutLinear from '@icons-d2/react/icons/magnifier-zoom-out-linear';
import MagnifierZoomOutBold from '@icons-d2/react/icons/magnifier-zoom-out-bold';

import ChartLine from '@icons-d2/react/pixelarticons/icons/chart-line';
import ChartLineSharp from '@icons-d2/react/pixelarticons/icons/chart-line-sharp';
import SquareAlert from '@icons-d2/react/pixelarticons/icons/square-alert';
import SquareAlertSharp from '@icons-d2/react/pixelarticons/icons/square-alert-sharp';
import WarningDiamond from '@icons-d2/react/pixelarticons/icons/warning-diamond';
import Anchor from '@icons-d2/react/pixelarticons/icons/anchor';
import AnchorSharp from '@icons-d2/react/pixelarticons/icons/anchor-sharp';
import ArrowDown from '@icons-d2/react/pixelarticons/icons/arrow-down';
import ArrowLeft from '@icons-d2/react/pixelarticons/icons/arrow-left';
import ArrowRight from '@icons-d2/react/pixelarticons/icons/arrow-right';
import ArrowUp from '@icons-d2/react/pixelarticons/icons/arrow-up';
import Bookmark from '@icons-d2/react/pixelarticons/icons/bookmark';
import BookmarkSharp from '@icons-d2/react/pixelarticons/icons/bookmark-sharp';
import BookOpen from '@icons-d2/react/pixelarticons/icons/book-open';
import BookOpenSharp from '@icons-d2/react/pixelarticons/icons/book-open-sharp';
import Box from '@icons-d2/react/pixelarticons/icons/box';
import Calendar from '@icons-d2/react/pixelarticons/icons/calendar';
import CalendarSharp from '@icons-d2/react/pixelarticons/icons/calendar-sharp';
import Check from '@icons-d2/react/pixelarticons/icons/check';
import CheckboxOn from '@icons-d2/react/pixelarticons/icons/checkbox-on';
import CheckboxOnSharp from '@icons-d2/react/pixelarticons/icons/checkbox-on-sharp';
import ChevronDown from '@icons-d2/react/pixelarticons/icons/chevron-down';
import ChevronLeft from '@icons-d2/react/pixelarticons/icons/chevron-left';
import ChevronRight from '@icons-d2/react/pixelarticons/icons/chevron-right';
import ChevronUp from '@icons-d2/react/pixelarticons/icons/chevron-up';
import Clipboard from '@icons-d2/react/pixelarticons/icons/clipboard';
import ClipboardSharp from '@icons-d2/react/pixelarticons/icons/clipboard-sharp';
import Grid2x3 from '@icons-d2/react/pixelarticons/icons/grid-2x3';
import Grid2x3Sharp from '@icons-d2/react/pixelarticons/icons/grid-2x3-sharp';
import Grid3x2 from '@icons-d2/react/pixelarticons/icons/grid-3x2';
import Grid3x2Sharp from '@icons-d2/react/pixelarticons/icons/grid-3x2-sharp';
import Copy from '@icons-d2/react/pixelarticons/icons/copy';
import CopySharp from '@icons-d2/react/pixelarticons/icons/copy-sharp';
import CornerDownLeft from '@icons-d2/react/pixelarticons/icons/corner-down-left';
import CornerDownLeftSharp from '@icons-d2/react/pixelarticons/icons/corner-down-left-sharp';
import Cpu from '@icons-d2/react/pixelarticons/icons/cpu';
import CpuSharp from '@icons-d2/react/pixelarticons/icons/cpu-sharp';
import Download from '@icons-d2/react/pixelarticons/icons/download';
import DownloadSharp from '@icons-d2/react/pixelarticons/icons/download-sharp';
import Pencil from '@icons-d2/react/pixelarticons/icons/pencil';
import ExternalLink from '@icons-d2/react/pixelarticons/icons/external-link';
import ExternalLinkSharp from '@icons-d2/react/pixelarticons/icons/external-link-sharp';
import Eye from '@icons-d2/react/pixelarticons/icons/eye';
import EyeOff from '@icons-d2/react/pixelarticons/icons/eye-off';
import File from '@icons-d2/react/pixelarticons/icons/file';
import FileSharp from '@icons-d2/react/pixelarticons/icons/file-sharp';
import FileText from '@icons-d2/react/pixelarticons/icons/file-text';
import FileTextSharp from '@icons-d2/react/pixelarticons/icons/file-text-sharp';
import Folder from '@icons-d2/react/pixelarticons/icons/folder';
import FolderSharp from '@icons-d2/react/pixelarticons/icons/folder-sharp';
import FolderPlus from '@icons-d2/react/pixelarticons/icons/folder-plus';
import FolderPlusSharp from '@icons-d2/react/pixelarticons/icons/folder-plus-sharp';
import SpeedMedium from '@icons-d2/react/pixelarticons/icons/speed-medium';
import Globe from '@icons-d2/react/pixelarticons/icons/globe';
import Grid2x22 from '@icons-d2/react/pixelarticons/icons/grid-2x2-2';
import Grid2x22Sharp from '@icons-d2/react/pixelarticons/icons/grid-2x2-2-sharp';
import Hash from '@icons-d2/react/pixelarticons/icons/hash';
import Headphone from '@icons-d2/react/pixelarticons/icons/headphone';
import Brush from '@icons-d2/react/pixelarticons/icons/brush';
import BrushSharp from '@icons-d2/react/pixelarticons/icons/brush-sharp';
import Clock from '@icons-d2/react/pixelarticons/icons/clock';
import Home from '@icons-d2/react/pixelarticons/icons/home';
import HomeSharp from '@icons-d2/react/pixelarticons/icons/home-sharp';
import Image2Plus from '@icons-d2/react/pixelarticons/icons/image-2-plus';
import Image2PlusSharp from '@icons-d2/react/pixelarticons/icons/image-2-plus-sharp';
import CircleInfo from '@icons-d2/react/pixelarticons/icons/circle-info';
import CircleInfoSolid from '@icons-d2/react/pixelarticons/icons/circle-info-solid';
import Blocks from '@icons-d2/react/pixelarticons/icons/blocks';
import BlocksSharp from '@icons-d2/react/pixelarticons/icons/blocks-sharp';
import Link from '@icons-d2/react/pixelarticons/icons/link';
import LinkSharp from '@icons-d2/react/pixelarticons/icons/link-sharp';
import ListBox from '@icons-d2/react/pixelarticons/icons/list-box';
import ListBoxSharp from '@icons-d2/react/pixelarticons/icons/list-box-sharp';
import Spinner from '@icons-d2/react/pixelarticons/icons/spinner';
import Expand from '@icons-d2/react/pixelarticons/icons/expand';
import Message from '@icons-d2/react/pixelarticons/icons/message';
import MessageSharp from '@icons-d2/react/pixelarticons/icons/message-sharp';
import Comment from '@icons-d2/react/pixelarticons/icons/comment';
import CommentSharp from '@icons-d2/react/pixelarticons/icons/comment-sharp';
import Collapse from '@icons-d2/react/pixelarticons/icons/collapse';
import Minus from '@icons-d2/react/pixelarticons/icons/minus';
import MoreHorizontal from '@icons-d2/react/pixelarticons/icons/more-horizontal';
import MoreHorizontalSharp from '@icons-d2/react/pixelarticons/icons/more-horizontal-sharp';
import Share from '@icons-d2/react/pixelarticons/icons/share';
import ShareSharp from '@icons-d2/react/pixelarticons/icons/share-sharp';
import Reload from '@icons-d2/react/pixelarticons/icons/reload';
import ReloadSharp from '@icons-d2/react/pixelarticons/icons/reload-sharp';
import ColorsSwatch from '@icons-d2/react/pixelarticons/icons/colors-swatch';
import ColorsSwatchSharp from '@icons-d2/react/pixelarticons/icons/colors-swatch-sharp';
import ArrowLeftBox from '@icons-d2/react/pixelarticons/icons/arrow-left-box';
import ArrowLeftBoxSharp from '@icons-d2/react/pixelarticons/icons/arrow-left-box-sharp';
import ArrowRightBox from '@icons-d2/react/pixelarticons/icons/arrow-right-box';
import ArrowRightBoxSharp from '@icons-d2/react/pixelarticons/icons/arrow-right-box-sharp';
import Attachment from '@icons-d2/react/pixelarticons/icons/attachment';
import AttachmentSharp from '@icons-d2/react/pixelarticons/icons/attachment-sharp';
import Play from '@icons-d2/react/pixelarticons/icons/play';
import Plus from '@icons-d2/react/pixelarticons/icons/plus';
import Presentation from '@icons-d2/react/pixelarticons/icons/presentation';
import PresentationSharp from '@icons-d2/react/pixelarticons/icons/presentation-sharp';
import Redo from '@icons-d2/react/pixelarticons/icons/redo';
import RedoSharp from '@icons-d2/react/pixelarticons/icons/redo-sharp';
import Refresh from '@icons-d2/react/pixelarticons/icons/refresh';
import RefreshSharp from '@icons-d2/react/pixelarticons/icons/refresh-sharp';
import RefreshSolid from '@icons-d2/react/pixelarticons/icons/refresh-solid';
import Directions from '@icons-d2/react/pixelarticons/icons/directions';
import DirectionsSharp from '@icons-d2/react/pixelarticons/icons/directions-sharp';
import Dock from '@icons-d2/react/pixelarticons/icons/dock';
import DockSharp from '@icons-d2/react/pixelarticons/icons/dock-sharp';
import Save from '@icons-d2/react/pixelarticons/icons/save';
import SaveSharp from '@icons-d2/react/pixelarticons/icons/save-sharp';
import Search from '@icons-d2/react/pixelarticons/icons/search';
import Scissors from '@icons-d2/react/pixelarticons/icons/scissors';
import ScissorsSharp from '@icons-d2/react/pixelarticons/icons/scissors-sharp';
import Gear from '@icons-d2/react/pixelarticons/icons/gear';
import GearSolid from '@icons-d2/react/pixelarticons/icons/gear-solid';
import Settings2 from '@icons-d2/react/pixelarticons/icons/settings-2';
import Settings2Sharp from '@icons-d2/react/pixelarticons/icons/settings-2-sharp';
import Shield from '@icons-d2/react/pixelarticons/icons/shield';
import ShieldSharp from '@icons-d2/react/pixelarticons/icons/shield-sharp';
import SlidersHorizontal from '@icons-d2/react/pixelarticons/icons/sliders-horizontal';
import Sparkles from '@icons-d2/react/pixelarticons/icons/sparkles';
import TextColums from '@icons-d2/react/pixelarticons/icons/text-colums';
import Square from '@icons-d2/react/pixelarticons/icons/square';
import SquareSharp from '@icons-d2/react/pixelarticons/icons/square-sharp';
import StopSolid from '@icons-d2/react/pixelarticons/icons/stop-solid';
import Grid3x3 from '@icons-d2/react/pixelarticons/icons/grid-3x3';
import Grid3x3Sharp from '@icons-d2/react/pixelarticons/icons/grid-3x3-sharp';
import Label from '@icons-d2/react/pixelarticons/icons/label';
import LabelSharp from '@icons-d2/react/pixelarticons/icons/label-sharp';
import LabelSolid from '@icons-d2/react/pixelarticons/icons/label-solid';
import Compass from '@icons-d2/react/pixelarticons/icons/compass';
import CompassSolid from '@icons-d2/react/pixelarticons/icons/compass-solid';
import Terminal from '@icons-d2/react/pixelarticons/icons/terminal';
import TerminalSharp from '@icons-d2/react/pixelarticons/icons/terminal-sharp';
import QuoteTextInline from '@icons-d2/react/pixelarticons/icons/quote-text-inline';
import Trash from '@icons-d2/react/pixelarticons/icons/trash';
import TrashSharp from '@icons-d2/react/pixelarticons/icons/trash-sharp';
import LetterT from '@icons-d2/react/pixelarticons/icons/letter-t';
import Undo from '@icons-d2/react/pixelarticons/icons/undo';
import UndoSharp from '@icons-d2/react/pixelarticons/icons/undo-sharp';
import Unlink from '@icons-d2/react/pixelarticons/icons/unlink';
import UnlinkSharp from '@icons-d2/react/pixelarticons/icons/unlink-sharp';
import Upload from '@icons-d2/react/pixelarticons/icons/upload';
import UploadSharp from '@icons-d2/react/pixelarticons/icons/upload-sharp';
import Wand from '@icons-d2/react/pixelarticons/icons/wand';
import WandSolid from '@icons-d2/react/pixelarticons/icons/wand-solid';
import Tools from '@icons-d2/react/pixelarticons/icons/tools';
import ToolsSolid from '@icons-d2/react/pixelarticons/icons/tools-solid';
import Close from '@icons-d2/react/pixelarticons/icons/close';
import Zap from '@icons-d2/react/pixelarticons/icons/zap';
import ZoomIn from '@icons-d2/react/pixelarticons/icons/zoom-in';
import ZoomOut from '@icons-d2/react/pixelarticons/icons/zoom-out';

export interface SolarIconPair {
  readonly linear: IconComponent;
  readonly bold: IconComponent;
  /** Mirror horizontally (for counter-clockwise variants of a glyph). */
  readonly mirror?: true;
}

export interface PixelartIconSet {
  readonly regular: IconComponent;
  /** Present when the Pixelarticons pack ships a Sharp cut. */
  readonly sharp?: IconComponent;
  /** Present when the Pixelarticons pack ships a Solid cut. */
  readonly solid?: IconComponent;
}

export interface IconDefinition {
  readonly solar: SolarIconPair;
  readonly pixelart: PixelartIconSet;
}

export const iconMap = {
  Activity: {
    solar: { linear: Pulse2Linear, bold: Pulse2Bold },
    pixelart: { regular: ChartLine, sharp: ChartLineSharp },
  },
  AlertCircle: {
    solar: { linear: DangerCircleLinear, bold: DangerCircleBold },
    pixelart: { regular: SquareAlert, sharp: SquareAlertSharp },
  },
  AlertTriangle: {
    solar: { linear: DangerTriangleLinear, bold: DangerTriangleBold },
    pixelart: { regular: WarningDiamond },
  },
  Anchor: {
    solar: { linear: PinLinear, bold: PinBold },
    pixelart: { regular: Anchor, sharp: AnchorSharp },
  },
  Pin: {
    solar: { linear: PinLinear, bold: PinBold },
    pixelart: { regular: Bookmark, sharp: BookmarkSharp },
  },
  ArrowDown: {
    solar: { linear: ArrowDownLinear, bold: ArrowDownBold },
    pixelart: { regular: ArrowDown },
  },
  ArrowLeft: {
    solar: { linear: ArrowLeftLinear, bold: ArrowLeftBold },
    pixelart: { regular: ArrowLeft },
  },
  ArrowRight: {
    solar: { linear: ArrowRightLinear, bold: ArrowRightBold },
    pixelart: { regular: ArrowRight },
  },
  ArrowUp: {
    solar: { linear: ArrowUpLinear, bold: ArrowUpBold },
    pixelart: { regular: ArrowUp },
  },
  BookMarked: {
    solar: { linear: BookBookmarkLinear, bold: BookBookmarkBold },
    pixelart: { regular: Bookmark, sharp: BookmarkSharp },
  },
  BookOpen: {
    solar: { linear: Notebook2Linear, bold: Notebook2Bold },
    pixelart: { regular: BookOpen, sharp: BookOpenSharp },
  },
  Box: {
    solar: { linear: BoxLinear, bold: BoxBold },
    pixelart: { regular: Box },
  },
  Calendar: {
    solar: { linear: CalendarLinear, bold: CalendarBold },
    pixelart: { regular: Calendar, sharp: CalendarSharp },
  },
  Check: {
    solar: { linear: CheckLinear, bold: CheckBold },
    pixelart: { regular: Check },
  },
  CheckCircle2: {
    solar: { linear: CheckCircleLinear, bold: CheckCircleBold },
    pixelart: { regular: CheckboxOn, sharp: CheckboxOnSharp },
  },
  ChevronDown: {
    solar: { linear: AltArrowDownLinear, bold: AltArrowDownBold },
    pixelart: { regular: ChevronDown },
  },
  ChevronLeft: {
    solar: { linear: AltArrowLeftLinear, bold: AltArrowLeftBold },
    pixelart: { regular: ChevronLeft },
  },
  ChevronRight: {
    solar: { linear: AltArrowRightLinear, bold: AltArrowRightBold },
    pixelart: { regular: ChevronRight },
  },
  ChevronUp: {
    solar: { linear: AltArrowUpLinear, bold: AltArrowUpBold },
    pixelart: { regular: ChevronUp },
  },
  ClipboardPaste: {
    solar: { linear: ClipboardPasteLinear, bold: ClipboardPasteBold },
    pixelart: { regular: Clipboard, sharp: ClipboardSharp },
  },
  Columns2: {
    solar: { linear: Columns2Linear, bold: Columns2Bold },
    pixelart: { regular: Grid2x3, sharp: Grid2x3Sharp },
  },
  Columns3: {
    solar: { linear: Columns3Linear, bold: Columns3Bold },
    pixelart: { regular: Grid3x2, sharp: Grid3x2Sharp },
  },
  Copy: {
    solar: { linear: CopyLinear, bold: CopyBold },
    pixelart: { regular: Copy, sharp: CopySharp },
  },
  CornerDownLeft: {
    solar: { linear: ReplyLinear, bold: ReplyBold },
    pixelart: { regular: CornerDownLeft, sharp: CornerDownLeftSharp },
  },
  Cpu: {
    solar: { linear: CpuLinear, bold: CpuBold },
    pixelart: { regular: Cpu, sharp: CpuSharp },
  },
  Download: {
    solar: { linear: DownloadLinear, bold: DownloadBold },
    pixelart: { regular: Download, sharp: DownloadSharp },
  },
  Edit2: {
    solar: { linear: PenLinear, bold: PenBold },
    pixelart: { regular: Pencil },
  },
  Edit3: {
    solar: { linear: Pen2Linear, bold: Pen2Bold },
    pixelart: { regular: Pencil },
  },
  ExternalLink: {
    solar: { linear: SquareShareLineLinear, bold: SquareShareLineBold },
    pixelart: { regular: ExternalLink, sharp: ExternalLinkSharp },
  },
  Eye: {
    solar: { linear: EyeLinear, bold: EyeBold },
    pixelart: { regular: Eye },
  },
  EyeOff: {
    solar: { linear: EyeClosedLinear, bold: EyeClosedBold },
    pixelart: { regular: EyeOff },
  },
  File: {
    solar: { linear: FileLinear, bold: FileBold },
    pixelart: { regular: File, sharp: FileSharp },
  },
  FilePlus: {
    solar: { linear: FileAddLinear, bold: FileAddBold },
    pixelart: { regular: File, sharp: FileSharp },
  },
  FileSearch: {
    solar: { linear: FileSearchLinear, bold: FileSearchBold },
    pixelart: { regular: File, sharp: FileSharp },
  },
  FileText: {
    solar: { linear: FileTextLinear, bold: FileTextBold },
    pixelart: { regular: FileText, sharp: FileTextSharp },
  },
  Folder: {
    solar: { linear: FolderLinear, bold: FolderBold },
    pixelart: { regular: Folder, sharp: FolderSharp },
  },
  FolderMinus: {
    solar: { linear: RemoveFolderLinear, bold: RemoveFolderBold },
    pixelart: { regular: Folder, sharp: FolderSharp },
  },
  FolderOpen: {
    solar: { linear: FolderOpenLinear, bold: FolderOpenBold },
    pixelart: { regular: Folder, sharp: FolderSharp },
  },
  FolderPlus: {
    solar: { linear: AddFolderLinear, bold: AddFolderBold },
    pixelart: { regular: FolderPlus, sharp: FolderPlusSharp },
  },
  Gauge: {
    solar: { linear: SpeedometerMiddleLinear, bold: SpeedometerMiddleBold },
    pixelart: { regular: SpeedMedium },
  },
  Globe: {
    solar: { linear: GlobeLinear, bold: GlobeBold },
    pixelart: { regular: Globe },
  },
  Grid2X2: {
    solar: { linear: Grid2x2Linear, bold: Grid2x2Bold },
    pixelart: { regular: Grid2x22, sharp: Grid2x22Sharp },
  },
  Hash: {
    solar: { linear: HashtagLinear, bold: HashtagBold },
    pixelart: { regular: Hash },
  },
  Headphones: {
    solar: { linear: HeadphonesRoundLinear, bold: HeadphonesRoundBold },
    pixelart: { regular: Headphone },
  },
  Highlighter: {
    solar: { linear: PaintBrushLinear, bold: PaintBrushBold },
    pixelart: { regular: Brush, sharp: BrushSharp },
  },
  History: {
    solar: { linear: HistoryLinear, bold: HistoryBold },
    pixelart: { regular: Clock },
  },
  Home: {
    solar: { linear: HomeLinear, bold: HomeBold },
    pixelart: { regular: Home, sharp: HomeSharp },
  },
  ImagePlus: {
    solar: { linear: GalleryAddLinear, bold: GalleryAddBold },
    pixelart: { regular: Image2Plus, sharp: Image2PlusSharp },
  },
  Info: {
    solar: { linear: InfoCircleLinear, bold: InfoCircleBold },
    pixelart: { regular: CircleInfo, solid: CircleInfoSolid },
  },
  Layers: {
    solar: { linear: LayersLinear, bold: LayersBold },
    pixelart: { regular: Blocks, sharp: BlocksSharp },
  },
  Link2: {
    solar: { linear: LinkLinear, bold: LinkBold },
    pixelart: { regular: Link, sharp: LinkSharp },
  },
  ListChecks: {
    solar: { linear: ChecklistLinear, bold: ChecklistBold },
    pixelart: { regular: ListBox, sharp: ListBoxSharp },
  },
  Loader2: {
    solar: { linear: LoaderLinear, bold: LoaderBold },
    pixelart: { regular: Spinner },
  },
  Maximize2: {
    solar: { linear: MaximizeLinear, bold: MaximizeBold },
    pixelart: { regular: Expand },
  },
  MessageCircle: {
    solar: { linear: ChatRoundLinear, bold: ChatRoundBold },
    pixelart: { regular: Message, sharp: MessageSharp },
  },
  MessageSquare: {
    solar: { linear: ChatSquareLinear, bold: ChatSquareBold },
    pixelart: { regular: Message, sharp: MessageSharp },
  },
  MessageSquarePlus: {
    solar: { linear: ChatSquareAddLinear, bold: ChatSquareAddBold },
    pixelart: { regular: Comment, sharp: CommentSharp },
  },
  Minimize2: {
    solar: { linear: MinimizeLinear, bold: MinimizeBold },
    pixelart: { regular: Collapse },
  },
  Minus: {
    solar: { linear: MinusLinear, bold: MinusBold },
    pixelart: { regular: Minus },
  },
  MoreHorizontal: {
    solar: { linear: MenuDotsLinear, bold: MenuDotsBold },
    pixelart: { regular: MoreHorizontal, sharp: MoreHorizontalSharp },
  },
  Network: {
    solar: { linear: StructureLinear, bold: StructureBold },
    pixelart: { regular: Share, sharp: ShareSharp },
  },
  Orbit: {
    solar: { linear: PlanetLinear, bold: PlanetBold },
    pixelart: { regular: Reload, sharp: ReloadSharp },
  },
  Palette: {
    solar: { linear: PaletteLinear, bold: PaletteBold },
    pixelart: { regular: ColorsSwatch, sharp: ColorsSwatchSharp },
  },
  PanelLeftClose: {
    solar: { linear: PanelLeftCloseLinear, bold: PanelLeftCloseBold },
    pixelart: { regular: ArrowLeftBox, sharp: ArrowLeftBoxSharp },
  },
  PanelLeftOpen: {
    solar: { linear: PanelLeftOpenLinear, bold: PanelLeftOpenBold },
    pixelart: { regular: ArrowRightBox, sharp: ArrowRightBoxSharp },
  },
  PanelRightClose: {
    solar: { linear: PanelRightCloseLinear, bold: PanelRightCloseBold },
    pixelart: { regular: ArrowRightBox, sharp: ArrowRightBoxSharp },
  },
  PanelRightOpen: {
    solar: { linear: PanelRightOpenLinear, bold: PanelRightOpenBold },
    pixelart: { regular: ArrowLeftBox, sharp: ArrowLeftBoxSharp },
  },
  Paperclip: {
    solar: { linear: PaperclipLinear, bold: PaperclipBold },
    pixelart: { regular: Attachment, sharp: AttachmentSharp },
  },
  Pencil: {
    solar: { linear: PenLinear, bold: PenBold },
    pixelart: { regular: Pencil },
  },
  PenLine: {
    solar: { linear: Pen2Linear, bold: Pen2Bold },
    pixelart: { regular: Pencil },
  },
  Play: {
    solar: { linear: PlayLinear, bold: PlayBold },
    pixelart: { regular: Play },
  },
  Plus: {
    solar: { linear: AddLinear, bold: AddBold },
    pixelart: { regular: Plus },
  },
  Presentation: {
    solar: { linear: PresentationGraphLinear, bold: PresentationGraphBold },
    pixelart: { regular: Presentation, sharp: PresentationSharp },
  },
  Redo2: {
    solar: { linear: UndoRightLinear, bold: UndoRightBold },
    pixelart: { regular: Redo, sharp: RedoSharp },
  },
  RefreshCw: {
    solar: { linear: RefreshLinear, bold: RefreshBold },
    pixelart: { regular: Refresh, sharp: RefreshSharp, solid: RefreshSolid },
  },
  RotateCcw: {
    solar: { linear: RestartLinear, bold: RestartBold, mirror: true },
    pixelart: { regular: Reload, sharp: ReloadSharp },
  },
  RotateClockwise: {
    solar: { linear: RestartLinear, bold: RestartBold },
    pixelart: { regular: Reload, sharp: ReloadSharp },
  },
  RotateCw: {
    solar: { linear: RestartLinear, bold: RestartBold },
    pixelart: { regular: Reload, sharp: ReloadSharp },
  },
  Route: {
    solar: { linear: RouteLinear, bold: RouteBold },
    pixelart: { regular: Directions, sharp: DirectionsSharp },
  },
  Rows2: {
    solar: { linear: Rows2Linear, bold: Rows2Bold },
    pixelart: { regular: Dock, sharp: DockSharp },
  },
  Save: {
    solar: { linear: DisketteLinear, bold: DisketteBold },
    pixelart: { regular: Save, sharp: SaveSharp },
  },
  ScanSearch: {
    solar: { linear: ObjectScanLinear, bold: ObjectScanBold },
    pixelart: { regular: Search },
  },
  Scissors: {
    solar: { linear: ScissorsLinear, bold: ScissorsBold },
    pixelart: { regular: Scissors, sharp: ScissorsSharp },
  },
  Search: {
    solar: { linear: MagnifierLinear, bold: MagnifierBold },
    pixelart: { regular: Search },
  },
  Settings: {
    solar: { linear: SettingsLinear, bold: SettingsBold },
    pixelart: { regular: Gear, solid: GearSolid },
  },
  Settings2: {
    solar: { linear: Tuning2Linear, bold: Tuning2Bold },
    pixelart: { regular: Settings2, sharp: Settings2Sharp },
  },
  ShieldCheck: {
    solar: { linear: ShieldCheckLinear, bold: ShieldCheckBold },
    pixelart: { regular: Shield, sharp: ShieldSharp },
  },
  SlidersHorizontal: {
    solar: { linear: Tuning4Linear, bold: Tuning4Bold },
    pixelart: { regular: SlidersHorizontal },
  },
  Sparkles: {
    solar: { linear: StarsLinear, bold: StarsBold },
    pixelart: { regular: Sparkles },
  },
  SplitSquareVertical: {
    solar: { linear: Columns2Linear, bold: Columns2Bold },
    pixelart: { regular: TextColums },
  },
  Square: {
    solar: { linear: StopLinear, bold: StopBold },
    pixelart: { regular: Square, sharp: SquareSharp, solid: StopSolid },
  },
  Table2: {
    solar: { linear: TableLinear, bold: TableBold },
    pixelart: { regular: Grid3x3, sharp: Grid3x3Sharp },
  },
  Tags: {
    solar: { linear: TagLinear, bold: TagBold },
    pixelart: { regular: Label, sharp: LabelSharp, solid: LabelSolid },
  },
  Telescope: {
    solar: { linear: TelescopeLinear, bold: TelescopeBold },
    pixelart: { regular: Compass, solid: CompassSolid },
  },
  Terminal: {
    solar: { linear: ProgrammingLinear, bold: ProgrammingBold },
    pixelart: { regular: Terminal, sharp: TerminalSharp },
  },
  TerminalSquare: {
    solar: { linear: ProgrammingLinear, bold: ProgrammingBold },
    pixelart: { regular: Terminal, sharp: TerminalSharp },
  },
  TextQuote: {
    solar: { linear: QuoteLinear, bold: QuoteBold },
    pixelart: { regular: QuoteTextInline },
  },
  Trash2: {
    solar: { linear: TrashBinTrashLinear, bold: TrashBinTrashBold },
    pixelart: { regular: Trash, sharp: TrashSharp },
  },
  Type: {
    solar: { linear: TextFormatLinear, bold: TextFormatBold },
    pixelart: { regular: LetterT },
  },
  Undo2: {
    solar: { linear: UndoLeftLinear, bold: UndoLeftBold },
    pixelart: { regular: Undo, sharp: UndoSharp },
  },
  Unlink: {
    solar: { linear: UnlinkLinear, bold: UnlinkBold },
    pixelart: { regular: Unlink, sharp: UnlinkSharp },
  },
  Upload: {
    solar: { linear: UploadLinear, bold: UploadBold },
    pixelart: { regular: Upload, sharp: UploadSharp },
  },
  Wand2: {
    solar: { linear: MagicWand3Linear, bold: MagicWand3Bold },
    pixelart: { regular: Wand, solid: WandSolid },
  },
  Wrench: {
    solar: { linear: ToolboxLinear, bold: ToolboxBold },
    pixelart: { regular: Tools, solid: ToolsSolid },
  },
  X: {
    solar: { linear: CloseLinear, bold: CloseBold },
    pixelart: { regular: Close },
  },
  Zap: {
    solar: { linear: BoltLinear, bold: BoltBold },
    pixelart: { regular: Zap },
  },
  ZoomIn: {
    solar: { linear: MagnifierZoomInLinear, bold: MagnifierZoomInBold },
    pixelart: { regular: ZoomIn },
  },
  ZoomOut: {
    solar: { linear: MagnifierZoomOutLinear, bold: MagnifierZoomOutBold },
    pixelart: { regular: ZoomOut },
  },
} as const satisfies Record<string, IconDefinition>;

export type IconName = keyof typeof iconMap;
export type IconDefinitionFor<K extends IconName> = (typeof iconMap)[K];
