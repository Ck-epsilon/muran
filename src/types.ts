export type Cue = {
  start: number;
  end: number;
  lines: string[];
  openEnded: boolean;
};

export type Track = {
  id: string;
  title: string;
  audioPath: string;
  subtitleName: string | null;
  subtitleStatus: "loaded" | "empty" | "error" | "none";
  subtitleError: string | null;
  cues: Cue[];
  offsetMs: number;
  played: boolean;
};

export type Work = {
  id: string;
  title: string;
  directory: string;
  tracks: Track[];
  artworks: string[];
  selectedArt: string | null;
};

export type Library = {
  root: string;
  works: Work[];
};

export type Caption = {
  lines: string[];
  startMs: number;
  endMs: number;
};

export type Playback = {
  phase: "empty" | "error" | "playing" | "paused";
  workId: string | null;
  trackId: string | null;
  title: string;
  playing: boolean;
  positionMs: number;
  durationMs: number;
  volume: number;
  muted: boolean;
  tone: "tuned" | "original";
  breath: number;
  caption: Caption | null;
  error: string | null;
  storageWarning: string | null;
  floating: boolean;
};

export type Snapshot = {
  playback: Playback;
  library: Library | null;
};

export type DrawerTab = "tracks" | "art" | "library" | "help";
