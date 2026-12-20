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

export type Tone = "original" | "tuned";

export type SentenceLoop = {
  active: boolean;
  cueIndex: number | null;
  pass: number;
  repeats: number;
  waiting: boolean;
  waitingMs: number;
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
  tone: Tone;
  breath: number;
  caption: Caption | null;
  error: string | null;
  audioRecovering: boolean;
  storageWarning: string | null;
  floating: boolean;
  windowMode: "main" | "floating" | "sill" | "tray";
  sentenceLoop: SentenceLoop;
};

export type Annotation = {
  id: string;
  workId: string;
  trackId: string;
  positionMs: number;
  workTitle: string;
  trackTitle: string;
  artwork: string | null;
  line: string;
  note: string;
  day: string;
  createdAtMs: number;
};

export type JournalTrack = {
  workId: string;
  trackId: string;
  workTitle: string;
  trackTitle: string;
  artwork: string | null;
  listenedMs: number;
  positionMs: number;
};

export type JournalDay = {
  date: string;
  tracks: JournalTrack[];
};

export type Preferences = {
  autoOrganize: boolean;
  glowEnabled: boolean;
  glowIntensity: number;
  reliefEnabled: boolean;
  reliefDepth: number;
  sentence: {
    beforeMs: number;
    afterMs: number;
    pauseMs: number;
    repeats: number;
  };
};

export type Snapshot = {
  playback: Playback;
  library: Library | null;
  root: string | null;
  notes: Annotation[];
  journal: JournalDay[];
  preferences: Preferences;
};

export type DeleteOutcome = {
  snapshot: Snapshot;
  cleanupWarning: string | null;
};

export type TransferOption = {
  id: string;
  label: string;
  format: string;
  fileCount: number;
  totalBytes: number;
  extras: {
    images: number;
    subtitles: number;
    documents: number;
    totalBytes: number;
  };
};

export type TransferInspection = {
  workId: string;
  title: string;
  suggestedFolder: string;
  existingFolder: boolean;
  options: TransferOption[];
};

export type TransferStatus =
  | "downloading"
  | "pausing"
  | "paused"
  | "done"
  | "failed"
  | "cancelling"
  | "cancelled";

export type TransferTask = {
  id: string;
  workId: string;
  title: string;
  folderName: string;
  optionLabel: string;
  status: TransferStatus;
  phase: "idle" | "connecting" | "receiving" | "finishing";
  totalBytes: number;
  doneBytes: number;
  speedBps: number;
  peakBps: number;
  filesTotal: number;
  filesDone: number;
  audioFiles: number;
  supplementaryFiles: number;
  connections: number;
  currentFile: string | null;
  error: string | null;
};

export type TransferSummary = {
  active: number;
  stopping: number;
  waiting: number;
  finished: number;
  total: number;
};

export type ClassicalTrack = {
  title: string;
  filename: string;
  durationMs: number;
  bytes: number;
  sha256: string;
  archivePath: string;
  url: string;
};

export type ClassicalEdition = {
  id: string;
  folder: string;
  cover: string;
  titleZh: string;
  titleEn: string;
  composerZh: string;
  composerEn: string;
  performer: string;
  roleZh: string;
  roleEn: string;
  year: string;
  recordingZh: string;
  recordingEn: string;
  license: string;
  licenseUrl: string;
  source: string;
  sourceUrl: string;
  sourcePageUrl: string;
  rightsNote: string;
  rightsNoteEn: string;
  transferNoteZh: string;
  transferNoteEn: string;
  taglineZh: string;
  taglineEn: string;
  itemId: string;
  tracks: ClassicalTrack[];
  trackCount: number;
  totalBytes: number;
  totalDurationMs: number;
  installedWorkId: string | null;
};

export type ClassicalCatalog = {
  schema: number;
  volume: number;
  titleZh: string;
  titleEn: string;
  editions: ClassicalEdition[];
};

export type ClassicalProgress = {
  editionId: string;
  phase: "downloading" | "finishing" | "cancelling" | "failed" | "cancelled" | "done";
  bytesDone: number;
  totalBytes: number;
  tracksDone: number;
  totalTracks: number;
  currentTitle: string | null;
  error: string | null;
  workId: string | null;
};

export type DrawerTab =
  | "tracks"
  | "art"
  | "library"
  | "notes"
  | "journal"
  | "preferences"
  | "help";
