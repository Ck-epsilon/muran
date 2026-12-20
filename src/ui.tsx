import type { SVGProps } from "react";
import type { Cue, Track } from "./types";

export function formatTime(milliseconds: number) {
  const total = Math.max(0, Math.floor(milliseconds / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  return hours > 0
    ? `${hours}:${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`
    : `${minutes}:${String(seconds).padStart(2, "0")}`;
}

export function errorText(error: unknown) {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return "这次没有完成，请再试一次。";
}

export function captionAt(track: Track | undefined, positionMs: number): string[] | null {
  if (!track) return null;
  const at = positionMs - track.offsetMs;
  const cue = track.cues.find((item) => at >= item.start && (at < item.end || item.openEnded));
  return cue ? cue.lines : null;
}

export function previewCue(cues: Cue[], positionMs: number, offsetMs: number) {
  const at = positionMs - offsetMs;
  return cues.find((item) => at >= item.start && (at < item.end || item.openEnded)) ?? null;
}

export function titleGlyph(title: string) {
  const characters = Array.from(title.trim());
  return characters.find((character) => /\p{L}/u.test(character)) ?? characters[0] ?? "幕";
}

type IconProps = SVGProps<SVGSVGElement> & { size?: number };

function Svg({ size = 18, children, ...rest }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" {...rest}>
      {children}
    </svg>
  );
}

export const PlayIcon = (props: IconProps) => <Svg {...props}><path d="M8 5.8 18.2 12 8 18.2Z" fill="currentColor" stroke="none" /></Svg>;
export const PauseIcon = (props: IconProps) => <Svg {...props}><path d="M8.2 6v12M15.8 6v12" strokeWidth="2.3" /></Svg>;
export const PreviousIcon = (props: IconProps) => <Svg {...props}><path d="M6 6v12M18 6.5 9 12l9 5.5Z" fill="currentColor" stroke="none" /></Svg>;
export const NextIcon = (props: IconProps) => <Svg {...props}><path d="M18 6v12M6 6.5 15 12l-9 5.5Z" fill="currentColor" stroke="none" /></Svg>;
export const VolumeIcon = (props: IconProps) => <Svg {...props}><path d="M4 9.5v5h3.3l4.2 3.4V6.1L7.3 9.5Z" fill="currentColor" stroke="none" /><path d="M15 9.1c1.5 1.6 1.5 4.2 0 5.8M17.7 6.5c3 3 3 8 0 11" /></Svg>;
export const MutedIcon = (props: IconProps) => <Svg {...props}><path d="M4 9.5v5h3.3l4.2 3.4V6.1L7.3 9.5Z" fill="currentColor" stroke="none" /><path d="m15.3 9.3 4.5 5.4m0-5.4-4.5 5.4" /></Svg>;
export const ChevronIcon = (props: IconProps) => <Svg {...props}><path d="m8.5 5 7 7-7 7" /></Svg>;
export const MinimizeIcon = (props: IconProps) => <Svg {...props}><path d="M6 12h12" /></Svg>;
export const MaximizeIcon = (props: IconProps) => <Svg {...props}><rect x="6" y="6" width="12" height="12" rx=".8" /></Svg>;
export const CloseIcon = (props: IconProps) => <Svg {...props}><path d="m6.5 6.5 11 11m0-11-11 11" /></Svg>;
export const FolderIcon = (props: IconProps) => <Svg {...props}><path d="M3.5 7.8a1 1 0 0 1 1-1h5l1.8 2h8.2a1 1 0 0 1 1 1v7.5a1 1 0 0 1-1 1h-15a1 1 0 0 1-1-1Z" /><path d="M3.5 10h17" /></Svg>;
export const RefreshIcon = (props: IconProps) => <Svg {...props}><path d="M19.3 8.2A8 8 0 1 0 20 14M19.3 4.6v3.8h-3.8" /></Svg>;
export const TrashIcon = (props: IconProps) => <Svg {...props}><path d="M4.5 7h15M9.3 7V4.8h5.4V7M6.8 7l.8 12.2h8.8L17.2 7M10 10.5v5.2M14 10.5v5.2" /></Svg>;
export const UpdateIcon = (props: IconProps) => <Svg {...props}><path d="M12 3.7v9.6m-3.8-3.6L12 13.5l3.8-3.8M5.2 16.6v1.5c0 1.1.9 2 2 2h9.6c1.1 0 2-.9 2-2v-1.5" /></Svg>;
export const ArrowIcon = (props: IconProps) => <Svg {...props}><path d="M4 12h15m-5.5-5.5L19 12l-5.5 5.5" /></Svg>;
export const SyncIcon = (props: IconProps) => <Svg {...props}><path d="M4 8h13m-3-3 3 3-3 3M20 16H7m3-3-3 3 3 3" /></Svg>;
export const PictureIcon = (props: IconProps) => <Svg {...props}><rect x="3.5" y="4.5" width="17" height="15" rx="2" /><circle cx="9" cy="10" r="1.4" fill="currentColor" stroke="none" /><path d="m4.5 17 4.8-4.4 3.4 3 2.6-2.3 4.2 3.8" /></Svg>;
export const LibraryIcon = (props: IconProps) => <Svg {...props}><rect x="3.8" y="3.8" width="6.4" height="6.4" rx="1.4" /><rect x="13.8" y="3.8" width="6.4" height="6.4" rx="1.4" /><rect x="3.8" y="13.8" width="6.4" height="6.4" rx="1.4" /><rect x="13.8" y="13.8" width="6.4" height="6.4" rx="1.4" /></Svg>;
export const CaptionIcon = (props: IconProps) => <Svg {...props}><rect x="3.5" y="5.5" width="17" height="13" rx="3" /><path d="M8 11h8M8 14.5h5" /></Svg>;
export const HeadphonesIcon = (props: IconProps) => <Svg {...props}><path d="M4.5 14v-2.7a7.5 7.5 0 0 1 15 0V14" /><rect x="3.5" y="12.5" width="3.8" height="6.5" rx="1.7" /><rect x="16.7" y="12.5" width="3.8" height="6.5" rx="1.7" /></Svg>;
export const ToneIcon = (props: IconProps) => <Svg {...props}><path d="M4 10v4M8 7v10M12 4.5v15M16 8v8M20 10v4" /></Svg>;
export const PinIcon = (props: IconProps) => <Svg {...props}><path d="M9 4h6M10.2 4l-.9 6.1-2.9 3.1v1.5h11.2v-1.5l-2.9-3.1L13.8 4M12 14.7V21" /></Svg>;
export const BookmarkIcon = (props: IconProps) => <Svg {...props}><path d="M6.5 4.2h11a1 1 0 0 1 1 1v15l-6.5-4.4-6.5 4.4v-15a1 1 0 0 1 1-1Z" /></Svg>;
export const JournalIcon = (props: IconProps) => <Svg {...props}><path d="M5.5 4.5A1.5 1.5 0 0 1 7 3h11.5v16H7a1.5 1.5 0 0 1-1.5-1.5Z" /><path d="M5.5 17.5A1.5 1.5 0 0 1 7 16h11.5M9 7.5h6M9 11h4" /></Svg>;
export const SettingsIcon = (props: IconProps) => <Svg {...props}><path d="M4 7h8m4 0h4M4 17h4m4 0h8" /><circle cx="14" cy="7" r="2" /><circle cx="10" cy="17" r="2" /></Svg>;
export const SillIcon = (props: IconProps) => <Svg {...props}><rect x="3.5" y="4.5" width="17" height="15" rx="2.4" /><circle cx="8" cy="9.5" r="1.4" fill="currentColor" stroke="none" /><path d="m4.5 16.5 4.5-3.8 3.2 2.7 2.8-2.2 4.5 3.3" /></Svg>;
export const InboxIcon = (props: IconProps) => <Svg {...props}><path d="M4 13.2V6.4a1.4 1.4 0 0 1 1.4-1.4h13.2A1.4 1.4 0 0 1 20 6.4v6.8M4 13.2l2.2 5.2a1.4 1.4 0 0 0 1.3.8h9a1.4 1.4 0 0 0 1.3-.8l2.2-5.2M4 13.2h4.3l1.3 2h4.8l1.3-2H20" /><path d="M12 5.8v5.9m-2.3-2.4L12 11.7l2.3-2.4" /></Svg>;
