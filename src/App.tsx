import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import CloseDialog, { type CloseChoice } from "./CloseDialog";
import ClassicalShelf, { OpenScoresIcon } from "./ClassicalShelf";
import Drawer from "./Drawer";
import PostcardStudio from "./PostcardStudio";
import ReliefPicture from "./ReliefPicture";
import { reliefCanRelightPath, reliefImageBytesAreAnimated, reliefNeedsStillProbe } from "./reliefMath";
import TransferLayer from "./Transfer";
import type { Annotation, ClassicalProgress, DeleteOutcome, DrawerTab, JournalDay, Library, Playback, Preferences, Snapshot, Tone, Track, TransferSummary, Work } from "./types";
import { UpdateBanner, updateActionLabel, updateNeedsAttention, useAppUpdater } from "./update";
import {
  ArrowIcon,
  BookmarkIcon,
  CaptionIcon,
  CloseIcon,
  FolderIcon,
  HeadphonesIcon,
  InboxIcon,
  JournalIcon,
  LibraryIcon,
  MaximizeIcon,
  MinimizeIcon,
  MutedIcon,
  NextIcon,
  PauseIcon,
  PinIcon,
  PictureIcon,
  PlayIcon,
  PreviousIcon,
  RefreshIcon,
  SettingsIcon,
  SillIcon,
  ToneIcon,
  UpdateIcon,
  VolumeIcon,
  errorText,
  formatTime,
  previewCue,
  titleGlyph,
} from "./ui";

const TONE_ORDER: Tone[] = ["original", "tuned"];
const DEFAULT_PREFERENCES: Preferences = {
  autoOrganize: true,
  glowEnabled: true,
  glowIntensity: 0.55,
  reliefEnabled: true,
  reliefDepth: 65,
  sentence: { beforeMs: 250, afterMs: 400, pauseMs: 800, repeats: 2 },
};

function WindowControls({ onMinimize, onMaximize, onClose }: { onMinimize: () => void; onMaximize: () => void; onClose: () => void }) {
  return (
    <div className="window-controls">
      <button className="window-button" onClick={onMinimize} aria-label="最小化窗口" title="最小化"><MinimizeIcon size={16} /></button>
      <button className="window-button" onClick={onMaximize} aria-label="最大化或还原窗口" title="最大化 / 还原"><MaximizeIcon size={15} /></button>
      <button className="window-button close" onClick={onClose} aria-label="关闭幕间" title="关闭幕间"><CloseIcon size={17} /></button>
    </div>
  );
}

function Brand({ compact = false }: { compact?: boolean }) {
  return (
    <div className={`brand ${compact ? "compact" : ""}`} aria-label="幕间">
      <span className="brand-seal" aria-hidden="true"><i /><i /></span>
      <span className="brand-word">幕间</span>
      {!compact && <span className="brand-latin">MURAN</span>}
    </div>
  );
}

function Welcome({ playback, working, onChoose, onRetry, onOpenScores }: { playback: Playback; working: boolean; onChoose: () => void; onRetry: () => void; onOpenScores: () => void }) {
  const failed = Boolean(playback.error);
  const minimize = () => { void invoke("minimize_window").catch(() => {}); };
  const maximize = () => { void invoke("toggle_maximize").catch(() => {}); };
  const close = () => { void invoke("close_window").catch(() => {}); };
  return (
    <div className="window-frame welcome-window">
      <header className="welcome-header" data-tauri-drag-region onDoubleClick={(event) => { if (!(event.target as HTMLElement).closest("button")) maximize(); }}>
        <Brand />
        <div className="welcome-header-space" data-tauri-drag-region />
        <span className="offline-mark">本机聆听室</span>
        <WindowControls onMinimize={minimize} onMaximize={maximize} onClose={close} />
      </header>
      <main className="welcome-main">
        <section className="welcome-copy">
          <p className="eyebrow">插画 · 字幕 · 声音</p>
          <h1>把喜欢的画面，<br /><span>留在声音身旁。</span></h1>
          <p className="welcome-lead">幕间把音乐、插画和字幕放在一个安静的房间里。<br className="wide-break" />不用整理文件名，也不必先学会怎么用。</p>
          {playback.storageWarning && <div className="welcome-error storage-warning" role="alert"><span>{playback.storageWarning}</span></div>}
          {failed && (
            <div className="welcome-error" role="alert">
              <span>上次的文件夹现在打不开：{playback.error}</span>
              <button onClick={onRetry}>再试一次</button>
            </div>
          )}
          <div className="welcome-actions">
            <button className="choose-button" onClick={onChoose} disabled={working}>
              <FolderIcon size={20} />
              <span>{working ? "正在打开…" : failed ? "选择另一个文件夹" : "选择聆听文件夹"}</span>
              <ArrowIcon size={18} />
            </button>
            <button className="open-scores-entry" onClick={onOpenScores}>
              <OpenScoresIcon size={22} />
              <span><b>开放古典</b><small>OPEN SCORES · 开放唱片，自由入座。</small></span>
              <ArrowIcon size={17} />
            </button>
            {failed && <button className="quiet-button" onClick={onRetry}>重试上次的文件夹</button>}
          </div>
          <p className="welcome-note">音乐和画面留在本机，无账号，不上传。更新访问 GitHub；开放古典只在你亲手请唱片入馆时访问 archive.org。</p>
          <div className="format-row" aria-label="支持的内容">
            <span>音频</span><b>MP3 · FLAC · WAV · OGG · M4A · AAC</b>
            <span>字幕</span><b>SRT · VTT · ASS · LRC · SBV</b>
          </div>
        </section>
        <section className="welcome-visual" aria-hidden="true">
          <div className="welcome-orbit orbit-one" />
          <div className="welcome-orbit orbit-two" />
          <div className="welcome-frame-back frame-left"><span>声</span></div>
          <div className="welcome-frame-back frame-right"><span>画</span></div>
          <div className="welcome-frame-main">
            <div className="frame-sky"><i className="frame-moon" /><i className="frame-star star-a" /><i className="frame-star star-b" /><i className="frame-horizon" /></div>
            <div className="frame-veil" />
            <div className="frame-caption">
              <span className="frame-kicker">今 夜 的 一 幕</span>
              <p>灯暗下来，<br />故事才开始。</p>
              <div className="frame-progress"><i /></div>
            </div>
          </div>
          <div className="welcome-caption-label"><span className="label-dot" />所见，即所听</div>
        </section>
      </main>
      <footer className="welcome-footer">
        <span>幕间 <i /> 为认真聆听而留白</span>
        <span>建立于本机 · 随时可以更换文件夹</span>
      </footer>
    </div>
  );
}

function ArtScene({ work, positionMs, track, caption, previewCaption, reliefEnabled, reliefDepth }: { work: Work; positionMs: number; track?: Track; caption: string[] | null; previewCaption: boolean; reliefEnabled: boolean; reliefDepth: number }) {
  const artPath = work.selectedArt;
  const [measured, setMeasured] = useState<{ path: string; ratio: number } | null>(null);
  const [failed, setFailed] = useState(false);
  const [reliefReadyFor, setReliefReadyFor] = useState<string | null>(null);
  const [reliefErrorFor, setReliefErrorFor] = useState<string | null>(null);
  const [reliefStillFor, setReliefStillFor] = useState<string | null>(null);
  useEffect(() => {
    setFailed(false);
    // A path is only a key for the current visit. Returning to a picture
    // that succeeded before must mount and finish a fresh engine pass before
    // hiding its original again; never inherit the previous visit's readiness.
    setReliefReadyFor(null);
  }, [artPath]);
  useEffect(() => {
    if (!reliefEnabled) {
      setReliefReadyFor(null);
      setReliefErrorFor(null);
    }
  }, [reliefEnabled]);
  useEffect(() => {
    setReliefStillFor(null);
    if (!artPath || !reliefEnabled || !reliefCanRelightPath(artPath) || !reliefNeedsStillProbe(artPath)) return;
    const controller = new AbortController();
    // Probe the local file before replacing the native image. A single
    // decoded frame cannot represent the later frames of WebP or APNG.
    void (async () => {
      try {
        const response = await fetch(convertFileSrc(artPath), { signal: controller.signal });
        if (!response.ok) return;
        const bytes = new Uint8Array(await response.arrayBuffer());
        if (!controller.signal.aborted && !reliefImageBytesAreAnimated(bytes)) setReliefStillFor(artPath);
      } catch {
        // No confirmed still image means no replacement: the original stays.
      }
    })();
    return () => controller.abort();
  }, [artPath, reliefEnabled]);
  if (!artPath || failed) {
    const monogram = titleGlyph(work.title);
    return (
      <div className="art-scene is-empty">
        <div className="empty-monogram" aria-hidden="true">{monogram}</div>
        <div className="empty-art-rule" aria-hidden="true"><i /></div>
      </div>
    );
  }
  const url = convertFileSrc(artPath);
  // Keyed by path so a newly selected picture can never inherit the previous
  // one's ratio (and briefly mount the relief with the wrong fit).
  const ratio = measured?.path === artPath ? measured.ratio : null;
  const wide = (ratio ?? 0) > 1.28;
  const stillConfirmed = !reliefNeedsStillProbe(artPath) || reliefStillFor === artPath;
  const showRelief = reliefEnabled && reliefCanRelightPath(artPath) && stillConfirmed && ratio !== null && reliefErrorFor !== artPath;
  const reliefVisible = showRelief && reliefReadyFor === artPath;
  const depth = Number.isFinite(reliefDepth) ? Math.min(100, Math.max(0, reliefDepth)) : 65;
  const flat = reliefVisible && depth <= 0;
  const onLoad = (event: React.SyntheticEvent<HTMLImageElement>) => {
    const image = event.currentTarget;
    if (image.naturalWidth > 0 && image.naturalHeight > 0) setMeasured({ path: artPath, ratio: image.naturalWidth / image.naturalHeight });
  };
  if (wide) {
    return (
      <div className="art-scene is-wide">
        {(!reliefVisible || flat) && <img className={`art-wide ${flat ? "is-flat" : ""}`} src={url} alt={`${work.title} 的插画`} draggable={false} onLoad={onLoad} onError={() => setFailed(true)} />}
        {showRelief && <ReliefPicture url={url} title={work.title} fit="cover" depth={depth} onReady={() => setReliefReadyFor(artPath)} onError={() => { setReliefReadyFor(null); setReliefErrorFor(artPath); }} />}
        <div className="art-wide-grade" />
        <div className="art-wide-vignette" />
      </div>
    );
  }
  return (
    <div className="art-scene is-portrait">
      <img className="art-ambient" src={url} alt="" aria-hidden="true" draggable={false} onError={() => setFailed(true)} />
      <div className="art-ambient-grade" />
      <div className="art-poster-wrap">
        {(!reliefVisible || flat) && <img className={`art-poster ${flat ? "is-flat" : ""}`} src={url} alt={`${work.title} 的插画`} draggable={false} onLoad={onLoad} onError={() => setFailed(true)} />}
        {showRelief && <ReliefPicture url={url} title={work.title} fit="contain" depth={depth} onReady={() => setReliefReadyFor(artPath)} onError={() => { setReliefReadyFor(null); setReliefErrorFor(artPath); }} />}
        <div className="art-poster-edge" />
      </div>
    </div>
  );
}

function Transport({ work, track, playback, scrub, onScrubChange, onScrubStart, onScrubEnd, volumeDraft, onVolume, onVolumeDone, onHeight, onTone }: {
  work: Work;
  track: Track;
  playback: Playback;
  scrub: number | null;
  onScrubChange: (value: number) => void;
  onScrubStart: () => void;
  onScrubEnd: () => void;
  volumeDraft: number | null;
  onVolume: (value: number) => void;
  onVolumeDone: () => void;
  onHeight: (height: number) => void;
  onTone: (tone: Tone) => void;
}) {
  const footerRef = useRef<HTMLElement>(null);
  useEffect(() => {
    const element = footerRef.current;
    if (!element) return;
    const publish = () => onHeight(Math.ceil(element.getBoundingClientRect().height));
    publish();
    const observer = new ResizeObserver(publish);
    observer.observe(element);
    return () => observer.disconnect();
  }, [onHeight]);
  const shownPosition = scrub ?? playback.positionMs;
  const duration = Math.max(playback.durationMs, 1);
  const progress = Math.min(100, Math.max(0, (shownPosition / duration) * 100));
  const volume = volumeDraft ?? Math.round(playback.volume * 100);
  const isPlaying = playback.playing;
  const act = (command: string, args?: Record<string, unknown>) => { void invoke(command, args).catch((error) => { console.error(error); }); };
  return (
    <footer className="transport" aria-label="播放控制" ref={footerRef}>
      <div className="transport-topline">
        <div className="now-playing">
          <span className="now-work">{work.title}</span>
          <h1>{track.title}</h1>
        </div>
      </div>
      <div className="timeline">
        <span className="time-label current" aria-label="当前时间">{formatTime(shownPosition)}</span>
        <input
          className="timeline-range"
          type="range"
          min={0}
          max={duration}
          step={100}
          value={Math.min(duration, Math.max(0, shownPosition))}
          style={{ "--fill": `${progress}%` } as CSSProperties}
          aria-label="播放进度"
          aria-valuetext={`${formatTime(shownPosition)}，共 ${formatTime(playback.durationMs)}`}
          onPointerDown={onScrubStart}
          onPointerUp={onScrubEnd}
          onPointerCancel={onScrubEnd}
          onChange={(event) => {
            const value = Number(event.currentTarget.value);
            onScrubChange(value);
          }}
          onKeyUp={(event) => {
            if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"].includes(event.key)) onScrubEnd();
          }}
        />
        <span className="time-label">{formatTime(playback.durationMs)}</span>
      </div>
      <div className="control-row">
        <div className="transport-buttons">
          <button className="skip-button" onClick={() => act("step", { delta: -1 })} aria-label="上一首" title="上一首（PageUp）"><PreviousIcon size={21} /></button>
          <button className={`play-button ${isPlaying ? "is-playing" : ""}`} onClick={() => act("toggle_play")} title={isPlaying ? "暂停（空格）" : "播放（空格）"} aria-label={isPlaying ? "暂停" : "播放"}>
            {isPlaying ? <PauseIcon size={22} /> : <PlayIcon size={22} />}
          </button>
          <button className="skip-button" onClick={() => act("step", { delta: 1 })} aria-label="下一首" title="下一首（PageDown）"><NextIcon size={21} /></button>
        </div>
        <div className="sound-controls">
          <div className={`volume-control ${playback.muted ? "is-muted" : ""}`}>
            <button className="mute-button" onClick={() => act("toggle_mute")} aria-pressed={playback.muted} aria-label={playback.muted ? "取消静音" : "静音"} title={playback.muted ? "取消静音（M）" : "静音（M）"}>
              {playback.muted ? <MutedIcon size={19} /> : <VolumeIcon size={19} />}
            </button>
            <input
              className="volume-range"
              type="range"
              min={0}
              max={100}
              step={1}
              value={volume}
              style={{ "--fill": `${volume}%` } as CSSProperties}
              aria-label="音量"
              aria-valuetext={`${volume}%`}
              title={`音量 ${volume}%（↑ ↓ 调整）`}
              onChange={(event) => {
                const value = Number(event.currentTarget.value);
                onVolume(value);
              }}
              onPointerUp={onVolumeDone}
              onKeyUp={onVolumeDone}
              onBlur={onVolumeDone}
              onPointerCancel={onVolumeDone}
            />
          </div>
          <div className={`tone-selector tone-${playback.tone}`} role="group" aria-label="声音选择">
            <ToneIcon size={17} />
            {([
              ["original", "原声", "原声直通，不改音色（E 切换）"],
              ["tuned", "调音", "更近耳的声音调校，保留左右空间（E 切换）"],
            ] as [Tone, string, string][]).map(([id, label, title]) => (
              <button
                key={id}
                type="button"
                className={playback.tone === id ? "active" : ""}
                aria-pressed={playback.tone === id}
                title={title}
                onClick={() => onTone(id)}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
      </div>
    </footer>
  );
}

export default function App() {
  const [library, setLibrary] = useState<Library | null>(null);
  const [playback, setPlayback] = useState<Playback | null>(null);
  const [drawer, setDrawer] = useState<DrawerTab | null>(null);
  const [fatal, setFatal] = useState<string | null>(null);
  const [working, setWorking] = useState(false);
  const [scrub, setScrub] = useState<number | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [volumeDraft, setVolumeDraft] = useState<number | null>(null);
  const [dockHeight, setDockHeight] = useState(112);
  const [controlsShown, setControlsShown] = useState(true);
  const [pinned, setPinned] = useState(false);
  const [notes, setNotes] = useState<Annotation[]>([]);
  const [journal, setJournal] = useState<JournalDay[]>([]);
  const [preferences, setPreferences] = useState<Preferences>(DEFAULT_PREFERENCES);
  const [closePrompt, setClosePrompt] = useState(false);
  const [postcardNote, setPostcardNote] = useState<Annotation | null>(null);
  const [transferOpen, setTransferOpen] = useState(false);
  const [classicalOpen, setClassicalOpen] = useState(false);
  const [libraryRoot, setLibraryRoot] = useState<string | null>(null);
  const [classicalArrival, setClassicalArrival] = useState<string | null>(null);
  const classicalOpenRef = useRef(false);
  classicalOpenRef.current = classicalOpen;
  const [transferSummary, setTransferSummary] = useState<TransferSummary>({ active: 0, stopping: 0, waiting: 0, finished: 0, total: 0 });
  const [reducedMotion, setReducedMotion] = useState(() =>
    typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches,
  );
  const scrubRef = useRef<number | null>(null);
  const draggingRef = useRef(false);
  const scrubSessionRef = useRef(0);
  const hideControlsTimer = useRef<number | null>(null);
  const chromeHoverRef = useRef(false);
  const pointerRef = useRef<{ x: number; y: number } | null>(null);
  const sentenceRequestRef = useRef(0);
  const preferenceRequestRef = useRef(0);
  const updates = useAppUpdater();

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    (async () => {
      try {
        unlisten = await listen<Playback>("playback", (event) => {
          if (!disposed) setPlayback(event.payload);
        });
      } catch (error) {
        if (!disposed) setFatal(errorText(error));
      }
      try {
        const snapshot = await invoke<Snapshot>("bootstrap");
        if (disposed) return;
        setLibrary(snapshot.library);
        setLibraryRoot(snapshot.root);
        setPlayback(snapshot.playback);
        setNotes(snapshot.notes ?? []);
        setJournal(snapshot.journal ?? []);
        setPreferences(snapshot.preferences ?? DEFAULT_PREFERENCES);
        requestAnimationFrame(() => requestAnimationFrame(() => {
          if (!disposed) void invoke("ready").catch((error) => setNotice(errorText(error)));
        }));
      } catch (error) {
        if (disposed) return;
        setFatal(errorText(error));
        requestAnimationFrame(() => { if (!disposed) void invoke("ready").catch(() => {}); });
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // A newly installed album can move the app from Welcome to the listening
  // room, replacing the shelf instance that listened for progress. Keep this
  // delivery in the always-mounted app so a done event is never lost there.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<ClassicalProgress>("classical-progress", (event) => {
      if (!disposed && classicalOpenRef.current && event.payload.phase === "done" && event.payload.workId) {
        setClassicalArrival(event.payload.workId);
      }
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    }).catch((error) => console.error("open classical arrival listener", error));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!classicalOpen) setClassicalArrival(null);
  }, [classicalOpen]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen("close-requested", () => {
      if (!disposed) setClosePrompt(true);
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    }).catch((error) => console.error("close prompt listener", error));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    const media = window.matchMedia("(prefers-reduced-motion: reduce)");
    const update = () => setReducedMotion(media.matches);
    update();
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  }, []);

  useEffect(() => {
    if (!notice) return;
    const timeout = window.setTimeout(() => setNotice(null), 4200);
    return () => window.clearTimeout(timeout);
  }, [notice]);

  useEffect(() => {
    scrubRef.current = null;
    draggingRef.current = false;
    scrubSessionRef.current += 1;
    setScrub(null);
  }, [playback?.trackId]);

  const work = library?.works.find((item) => item.id === playback?.workId) ?? library?.works[0];
  const track = work?.tracks.find((item) => item.id === playback?.trackId) ?? work?.tracks[0];

  const applySnapshot = (snapshot: Snapshot) => {
    setLibrary(snapshot.library);
    setLibraryRoot(snapshot.root);
    setPlayback(snapshot.playback);
    setNotes(snapshot.notes ?? []);
    setJournal(snapshot.journal ?? []);
    if (snapshot.preferences) setPreferences(snapshot.preferences);
  };

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<Snapshot>("library-changed", (event) => {
      if (!disposed) applySnapshot(event.payload);
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    }).catch((error) => console.error("library listener", error));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // The drawer is also a small window onto live moments. Refresh on opening it
  // and gently while the journal is visible, without polling on the main view.
  useEffect(() => {
    if (!drawer) return;
    let disposed = false;
    const refresh = () => {
      const request = preferenceRequestRef.current;
      void invoke<Snapshot>("bootstrap").then((snapshot) => {
        // A bootstrap begun before a relief/glow edit may finish after the
        // command has acknowledged newer pixels. Never let it restore the old
        // controls over the saved value.
        if (!disposed && request === preferenceRequestRef.current) applySnapshot(snapshot);
      }).catch(() => {});
    };
    refresh();
    if (drawer !== "journal") return () => { disposed = true; };
    const timer = window.setInterval(refresh, 2000);
    return () => {
      disposed = true;
      window.clearInterval(timer);
    };
  }, [drawer]);

  const playbackAction = async (command: string, args?: Record<string, unknown>) => {
    try {
      const result = await invoke<Playback>(command, args);
      setPlayback(result);
      return result;
    } catch (error) {
      setNotice(errorText(error));
      return undefined;
    }
  };

  const chooseFolder = async () => {
    if (working) return;
    setWorking(true);
    try {
      applySnapshot(await invoke<Snapshot>("choose_folder"));
      setDrawer(null);
    } catch (error) {
      setNotice(errorText(error));
    } finally {
      setWorking(false);
    }
  };

  const chooseRootForClassical = async () => {
    if (working) throw new Error("文件夹正在打开，稍等片刻。");
    setWorking(true);
    try {
      const snapshot = await invoke<Snapshot>("choose_folder");
      applySnapshot(snapshot);
      setDrawer(null);
    } catch (error) {
      throw new Error(errorText(error));
    } finally {
      setWorking(false);
    }
  };

  const listenToClassical = async (workId: string): Promise<boolean> => {
    let next = await playbackAction("select_work", { id: workId });
    if (!next || next.error) return false;
    if (!next.playing) next = await playbackAction("toggle_play");
    if (!next || next.error) return false;
    setClassicalOpen(false);
    setDrawer(null);
    return true;
  };

  const openClassical = () => {
    setDrawer(null);
    setTransferOpen(false);
    setClassicalArrival(null);
    setClassicalOpen(true);
  };

  const rescan = async () => {
    if (working) return;
    setWorking(true);
    try {
      const snapshot = await invoke<Snapshot>("rescan");
      applySnapshot(snapshot);
      if (snapshot.playback.error) setNotice(snapshot.playback.error);
    } catch (error) {
      setNotice(errorText(error));
    } finally {
      setWorking(false);
    }
  };

  const selectTrack = async (id: string) => {
    const next = await playbackAction("select_track", { id });
    if (next) setDrawer(null);
  };

  const selectWork = async (id: string) => {
    const next = await playbackAction("select_work", { id });
    if (next) setDrawer(null);
  };

  const selectArt = async (artwork: string) => {
    if (!work) return;
    try {
      applySnapshot(await invoke<Snapshot>("select_art", { workId: work.id, artwork }));
    } catch (error) {
      setNotice(errorText(error));
    }
  };

  const enterFloating = async () => {
    try {
      await invoke("enter_floating");
    } catch (error) {
      setNotice(errorText(error));
    }
  };

  const enterSill = async () => {
    try {
      await invoke("enter_sill");
    } catch (error) {
      setNotice(errorText(error));
    }
  };

  const changeSentence = async (sentence: Preferences["sentence"]) => {
    const request = ++sentenceRequestRef.current;
    try {
      const snapshot = await invoke<Snapshot>("set_sentence_settings", sentence);
      if (request === sentenceRequestRef.current) applySnapshot(snapshot);
    } catch (error) {
      setNotice(errorText(error));
    }
  };

  const changeGlow = async (enabled: boolean, intensity: number) => {
    const request = ++preferenceRequestRef.current;
    try {
      const snapshot = await invoke<Snapshot>("set_glow", { enabled, intensity });
      if (request === preferenceRequestRef.current) applySnapshot(snapshot);
    } catch (error) {
      setNotice(errorText(error));
    }
  };

  const changeAutoOrganize = async (enabled: boolean) => {
    const request = ++preferenceRequestRef.current;
    setPreferences((previous) => ({ ...previous, autoOrganize: enabled }));
    try {
      const snapshot = await invoke<Snapshot>("set_auto_organize", { enabled });
      if (request === preferenceRequestRef.current) applySnapshot(snapshot);
    } catch (error) {
      if (request !== preferenceRequestRef.current) return;
      setNotice(errorText(error));
      try {
        const snapshot = await invoke<Snapshot>("bootstrap");
        if (request === preferenceRequestRef.current) applySnapshot(snapshot);
      } catch {
        // The notice already explains that this change was not saved.
      }
    }
  };

  const deleteWork = async (id: string): Promise<boolean> => {
    if (working) {
      setNotice("正在读取聆听文件夹，请稍候再删除。");
      return false;
    }
    try {
      const outcome = await invoke<DeleteOutcome>("delete_work", { id });
      applySnapshot(outcome.snapshot);
      if (outcome.cleanupWarning) {
        // The persistent alert in the snapshot reports the incomplete cleanup.
        // Do not replace it with a transient claim that every file is gone.
        setNotice(null);
      } else {
        setNotice("已删除作品；它的文件夹及其中所有文件已永久移除。");
      }
      return true;
    } catch (error) {
      setNotice(errorText(error));
      try {
        // A failed rename restores playback, and an incomplete physical
        // cleanup has already removed the work from the library. In both
        // cases the refreshed snapshot is the authority.
        applySnapshot(await invoke<Snapshot>("bootstrap"));
      } catch {
        // Keep the deletion error visible; the next scan can refresh.
      }
      return false;
    }
  };

  const changeRelief = async (enabled: boolean, depth: number) => {
    if (!Number.isFinite(depth)) return;
    const nextDepth = Math.min(100, Math.max(0, depth));
    const request = ++preferenceRequestRef.current;
    // Depth is applied to the pixels before the disk round-trip finishes;
    // older snapshots are then dropped so a slow reply cannot roll it back.
    setPreferences((previous) => ({ ...previous, reliefEnabled: enabled, reliefDepth: nextDepth }));
    try {
      const snapshot = await invoke<Snapshot>("set_relief", { enabled, depth: nextDepth });
      if (request === preferenceRequestRef.current) applySnapshot(snapshot);
    } catch (error) {
      if (request !== preferenceRequestRef.current) return;
      setNotice(errorText(error));
      try {
        const snapshot = await invoke<Snapshot>("bootstrap");
        if (request === preferenceRequestRef.current) applySnapshot(snapshot);
      } catch {
        // The notice already explains that this change was not saved.
      }
    }
  };

  const chooseClose = async (choice: CloseChoice) => {
    if (choice === "sill") {
      await invoke("enter_sill");
      setClosePrompt(false);
    } else if (choice === "tray") {
      await invoke("minimize_to_tray");
      setClosePrompt(false);
    } else {
      await invoke("exit_app");
    }
  };

  const chooseSubtitle = async () => {
    try {
      applySnapshot(await invoke<Snapshot>("choose_subtitle"));
    } catch (error) {
      setNotice(errorText(error));
    }
  };

  const togglePin = async () => {
    try {
      setPinned(await invoke<boolean>("toggle_always_on_top"));
    } catch (error) {
      setNotice(errorText(error));
    }
  };

  const subtitleAction = async (command: string, args?: Record<string, unknown>) => {
    try {
      applySnapshot(await invoke<Snapshot>(command, args));
    } catch (error) {
      setNotice(errorText(error));
    }
  };

  const setScrubValue = (value: number) => {
    scrubRef.current = value;
    setScrub(value);
  };

  const startScrub = () => {
    scrubSessionRef.current += 1;
    draggingRef.current = true;
    setScrubValue(playback?.positionMs ?? 0);
  };

  const commitScrub = async () => {
    if (!draggingRef.current) return;
    draggingRef.current = false;
    const session = scrubSessionRef.current;
    const target = scrubRef.current;
    if (target === null) { setScrub(null); return; }
    await playbackAction("seek", { positionMs: target });
    if (scrubSessionRef.current === session) {
      scrubRef.current = null;
      setScrub(null);
    }
  };

  const changeScrub = (value: number) => {
    setScrubValue(value);
    // Range changes made with a mouse are committed on release. A change with no
    // active pointer is a keyboard step and should be heard immediately.
    if (!draggingRef.current) {
      draggingRef.current = true;
      scrubSessionRef.current += 1;
      const session = scrubSessionRef.current;
      window.setTimeout(() => { if (scrubSessionRef.current === session) void commitScrub(); }, 0);
    }
  };

  const changeVolume = async (value: number) => {
    setVolumeDraft(value);
    await playbackAction("set_volume", { value: value / 100 });
  };

  const minimize = () => { void invoke("minimize_window").catch((error) => setNotice(errorText(error))); };
  const maximize = () => { void invoke("toggle_maximize").catch((error) => setNotice(errorText(error))); };
  const close = () => { void invoke("close_window").catch((error) => setNotice(errorText(error))); };

  const clearHideTimer = () => {
    if (hideControlsTimer.current !== null) window.clearTimeout(hideControlsTimer.current);
    hideControlsTimer.current = null;
  };

  const armHideTimer = () => {
    clearHideTimer();
    hideControlsTimer.current = window.setTimeout(() => {
      hideControlsTimer.current = null;
      setControlsShown(false);
    }, 2600);
  };

  // The room settles into the work itself. Moving the pointer, using a key or
  // touching a control brings the working layer back; while paused it stays in
  // view so the way forward never has to be guessed.
  const wakeControls = (event?: React.PointerEvent<HTMLDivElement>) => {
    if (event) {
      pointerRef.current = { x: event.clientX, y: event.clientY };
      chromeHoverRef.current = Boolean((event.target as Element).closest?.(".room-header, .transport"));
    }
    setControlsShown(true);
    if (playback?.playing && drawer === null && scrub === null && volumeDraft === null) {
      if (chromeHoverRef.current) clearHideTimer();
      else {
        armHideTimer();
        // The first move may land on the art while the controls are invisible.
        // Once they appear beneath the same pointer, keep them there until it leaves.
        if (event) {
          const pointer = { x: event.clientX, y: event.clientY };
          window.setTimeout(() => {
            if (pointerRef.current?.x !== pointer.x || pointerRef.current?.y !== pointer.y) return;
            const under = document.elementFromPoint(pointer.x, pointer.y);
            if (under?.closest(".room-header, .transport")) {
              chromeHoverRef.current = true;
              clearHideTimer();
            }
          }, 40);
        }
      }
    }
  };

  useEffect(() => {
    clearHideTimer();
    if (!playback?.playing || drawer !== null || scrub !== null || volumeDraft !== null) {
      setControlsShown(true);
      return;
    }
    if (chromeHoverRef.current) return clearHideTimer;
    armHideTimer();
    return clearHideTimer;
  }, [playback?.playing, drawer, scrub, volumeDraft]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey) return;
      // Modal studio/dialog owns its keys (including Escape and Tab), and no
      // listening shortcut should fire underneath it.
      if (classicalOpen || closePrompt || postcardNote) return;
      if (library && playback) wakeControls();
      const target = event.target as HTMLElement | null;
      const tag = target?.tagName?.toLowerCase();
      const range = tag === "input" && (target as HTMLInputElement).type === "range";
      const editing = (tag === "input" && !range) || tag === "textarea" || tag === "select" || target?.isContentEditable;
      if (event.key === "Escape") {
        if (drawer) setDrawer(null);
        return;
      }
      if (editing || !library || !playback || !work || !track) return;
      if (event.key === "F5") {
        event.preventDefault();
        if (!working) void rescan();
        return;
      }
      if (drawer) {
        const lower = event.key.toLowerCase();
        if (lower === "l") setDrawer("tracks");
        else if (lower === "c") setDrawer("art");
        else if (lower === "o") setDrawer("library");
        else if (lower === "h") setDrawer("help");
        return;
      }
      // Enter still activates a focused button for keyboard navigation. Space
      // belongs to playback even after a mouse click left focus on a control,
      // and sliders do not capture the listening shortcuts either.
      if (tag === "button" && event.key === "Enter") return;
      if (event.code === "Space") {
        event.preventDefault();
        void playbackAction("toggle_play");
      } else if (event.shiftKey && event.key === "PageUp") {
        event.preventDefault();
        void playbackAction("sentence_step", { delta: -1 });
      } else if (event.shiftKey && event.key === "PageDown") {
        event.preventDefault();
        void playbackAction("sentence_step", { delta: 1 });
      } else if (event.key === "PageUp") {
        event.preventDefault();
        void playbackAction("step", { delta: -1 });
      } else if (event.key === "PageDown") {
        event.preventDefault();
        void playbackAction("step", { delta: 1 });
      } else if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
        event.preventDefault();
        const delta = event.key === "ArrowLeft" ? -5000 : 5000;
        void playbackAction("seek", { positionMs: Math.min(Math.max(0, playback.positionMs + delta), Math.max(0, playback.durationMs - 60)) });
      } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
        event.preventDefault();
        const percent = Math.min(100, Math.max(0, Math.round(playback.volume * 100) + (event.key === "ArrowUp" ? 5 : -5)));
        void playbackAction("set_volume", { value: percent / 100 });
      } else if (event.key === "Home") {
        event.preventDefault();
        void playbackAction("seek", { positionMs: 0 });
      } else if (event.key === "End") {
        event.preventDefault();
        if (playback.durationMs > 1300) void playbackAction("seek", { positionMs: playback.durationMs - 1200 });
      } else if (event.key === "Enter" && playback.phase === "error") {
        event.preventDefault();
        void playbackAction("toggle_play");
      } else if (event.key.toLowerCase() === "m") {
        event.preventDefault();
        void playbackAction("toggle_mute");
      } else if (event.key.toLowerCase() === "e") {
        event.preventDefault();
        const next = TONE_ORDER[(TONE_ORDER.indexOf(playback.tone) + 1) % TONE_ORDER.length];
        void playbackAction("set_tone", { tone: next });
      } else if (event.key.toLowerCase() === "s") {
        event.preventDefault();
        void playbackAction("toggle_sentence_loop");
      } else if (event.key.toLowerCase() === "t") {
        event.preventDefault();
        void togglePin();
      } else if (event.key.toLowerCase() === "b") {
        event.preventDefault();
        void enterFloating();
      } else if (event.key.toLowerCase() === "v") {
        event.preventDefault();
        void chooseSubtitle();
      } else if (event.key.toLowerCase() === "r") {
        event.preventDefault();
        void (async () => {
          if (playback.phase === "error") {
            await playbackAction("toggle_play");
            return;
          }
          const next = await playbackAction("seek", { positionMs: 0 });
          if (next && !next.playing) await playbackAction("toggle_play");
        })();
      } else if (event.key.toLowerCase() === "l") {
        event.preventDefault();
        setDrawer("tracks");
      } else if (event.key.toLowerCase() === "c") {
        event.preventDefault();
        setDrawer("art");
      } else if (event.key.toLowerCase() === "o") {
        event.preventDefault();
        setDrawer("library");
      } else if (event.key.toLowerCase() === "h") {
        event.preventDefault();
        setDrawer("help");
      } else if (event.code === "Comma" || event.code === "Period" || event.key === "Backspace") {
        event.preventDefault();
        if (event.key === "Backspace") void subtitleAction("reset_offset");
        else void subtitleAction("nudge_offset", { deltaMs: (event.code === "Comma" ? -1 : 1) * (event.shiftKey ? 20 : 100) });
      } else if (event.key === "[" || event.key === "]") {
        event.preventDefault();
        const index = library.works.findIndex((item) => item.id === work.id);
        const target = index + (event.key === "[" ? -1 : 1);
        if (target >= 0 && target < library.works.length) void playbackAction("select_work", { id: library.works[target].id });
      } else {
        const match = /^(?:Digit|Numpad)([0-9])$/.exec(event.code);
        if (match) {
          event.preventDefault();
          const index = match[1] === "0" ? 9 : Number(match[1]) - 1;
          if (index < work.tracks.length) void playbackAction("select_track", { id: work.tracks[index].id });
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  });

  const closePromptView = closePrompt ? (
    <CloseDialog onChoose={chooseClose} onCancel={() => setClosePrompt(false)} />
  ) : null;
  const classicalShelfView = (
    <ClassicalShelf
      open={classicalOpen}
      library={library}
      hasLibrary={Boolean(libraryRoot)}
      onClose={() => setClassicalOpen(false)}
      onListen={listenToClassical}
      onChooseRoot={chooseRootForClassical}
      arrival={classicalArrival}
      onArrivalConsumed={() => setClassicalArrival(null)}
    />
  );

  if (fatal) {
    return (
      <>
        <div className="window-frame fatal-window">
          <div className="fatal-mark">幕间</div>
          <h1>这一幕没能亮起来。</h1>
          <p>{fatal}</p>
          <button className="quiet-button" onClick={close}>关闭</button>
        </div>
        {closePromptView}
      </>
    );
  }
  if (!playback) return <div className="window-frame boot-frame" />;
  if (!library || !work || !track) {
    return (
      <>
        <Welcome playback={playback} working={working} onChoose={() => void chooseFolder()} onRetry={() => void rescan()} onOpenScores={openClassical} />
        <UpdateBanner status={updates.status} onInstall={() => { void updates.installNow(); }} onRetry={updates.retry} onDismiss={updates.dismiss} />
        {closePromptView}
        {notice && <div className="notice" role="status"><span>{notice}</span><button onClick={() => setNotice(null)} aria-label="关闭提示"><CloseIcon size={15} /></button></div>}
        <TransferLayer library={null} open={transferOpen} onOpenChange={setTransferOpen} onOpenLibrary={() => {}} onNotice={setNotice} onSummaryChange={setTransferSummary} />
        {classicalShelfView}
      </>
    );
  }

  const shownPosition = scrub ?? playback.positionMs;
  const previewCaption = scrub !== null ? previewCue(track.cues, scrub, track.offsetMs)?.lines ?? null : null;
  const captionLines = scrub !== null ? previewCaption : playback.caption?.lines ?? null;
  const duration = Math.max(playback.durationMs, 1);
  const progress = Math.min(100, Math.max(0, (shownPosition / duration) * 100));
  const glowIntensity = Math.min(1, Math.max(0, preferences.glowIntensity));
  const glowBreath = preferences.glowEnabled && !reducedMotion ? playback.breath : 0;
  const glowAlpha = !preferences.glowEnabled
    ? 0
    : reducedMotion
      ? 0.025 + glowIntensity * 0.075
      : Math.min(0.6, 0.025 + glowBreath * (0.3 * glowIntensity / 0.55));
  const roomStyle = {
    "--breath": glowBreath.toFixed(3),
    "--glow-alpha": glowAlpha.toFixed(3),
    "--progress": `${progress}%`,
    "--dock-height": `${dockHeight}px`,
  } as CSSProperties;
  const pendingUpdate = updateNeedsAttention(updates.status);
  const transferLabel = transferSummary.active > 0
    ? `收件 · ${transferSummary.active} 件正在收${transferSummary.stopping > 0 ? `，${transferSummary.stopping} 件正在停` : ""}${transferSummary.waiting > 0 ? `，${transferSummary.waiting} 件待处理` : ""}`
    : transferSummary.stopping > 0
      ? `收件 · ${transferSummary.stopping} 件正在停${transferSummary.waiting > 0 ? `，${transferSummary.waiting} 件待处理` : ""}`
      : transferSummary.waiting > 0
      ? `收件 · ${transferSummary.waiting} 件待处理`
      : transferSummary.finished > 0
        ? `收件 · ${transferSummary.finished} 件已收好`
        : "收件 · 把 asmr.one 的作品地址拖进来，或粘贴地址";

  return (
    <div className="window-frame room" style={roomStyle} data-controls={controlsShown ? "awake" : "quiet"} data-glow={!preferences.glowEnabled ? "off" : reducedMotion ? "still" : "breath"} data-relief={preferences.reliefEnabled ? "on" : "original"} data-update-banner={updates.status.visible ? "shown" : "hidden"} data-update-phase={updates.status.phase} onPointerMove={wakeControls} onPointerDown={wakeControls} onPointerLeave={() => { chromeHoverRef.current = false; wakeControls(); }}>
      <ArtScene work={work} positionMs={shownPosition} track={track} caption={captionLines} previewCaption={scrub !== null} reliefEnabled={preferences.reliefEnabled} reliefDepth={preferences.reliefDepth} />
      <div className="breath-wash" aria-hidden="true" />
      <div className="room-veil" aria-hidden="true" />
      <header className="room-header" data-tauri-drag-region onDoubleClick={(event) => { if (!(event.target as HTMLElement).closest("button")) maximize(); }}>
        <div className="room-brand-area" data-tauri-drag-region><Brand /></div>
        <div className="room-header-fill" data-tauri-drag-region />
        <nav className="room-nav" aria-label="聆听室工具">
          <button className="moment-entry classical-entry" onClick={openClassical} aria-label="开放古典，唱片册" title="开放古典 · 八张自由入座的唱片"><OpenScoresIcon size={19} /></button>
          <button onClick={() => setDrawer("art")} aria-label="插画" title="插画 · 切换这部作品的主画面"><PictureIcon size={18} /></button>
          <button onClick={() => setDrawer("tracks")} aria-label="曲目" title="曲目 · 查看曲目与字幕同步"><HeadphonesIcon size={18} /></button>
          <button onClick={() => setDrawer("library")} aria-label={`馆藏，共 ${library.works.length} 部作品`} title={`馆藏 · ${library.works.length} 部作品 · 点击浏览`}><LibraryIcon size={17} /></button>
          <button className="moment-entry notes-entry" onClick={() => setDrawer("notes")} aria-label={`留声旁注，旁注架有 ${notes.length} 张`} title="留声旁注 · 留在此刻，也可以写一句只给自己看的话"><BookmarkIcon size={17} />{notes.length > 0 && <span className="nav-badge" aria-hidden="true">{notes.length > 99 ? "99+" : notes.length}</span>}</button>
          <button className="moment-entry journal-entry" onClick={() => setDrawer("journal")} aria-label={`聆听手账，有 ${journal.length} 天的记录`} title="聆听手账 · 真正聆听的时间，只存在本机"><JournalIcon size={18} /></button>
          <button className="moment-entry preferences-entry" onClick={() => setDrawer("preferences")} aria-label="聆听偏好" title="聆听偏好 · 一句之间、随声呼吸与调音"><SettingsIcon size={17} /></button>
          <button className={`moment-entry transfer-entry ${transferOpen ? "active" : ""}`} onClick={() => setTransferOpen((value) => !value)} aria-label={`收件台，${transferLabel}`} title={`${transferLabel} · 点击查看`}><InboxIcon size={18} />{transferSummary.total > 0 && <span className="nav-badge" aria-hidden="true">{transferSummary.total > 99 ? "99+" : transferSummary.total}</span>}</button>
          <button className="sill-entry" onClick={() => void enterSill()} aria-label="窗台模式" title="窗台模式 · 收起主窗，留一张置顶小画窗，声音继续"><SillIcon size={19} /></button>
          <button className={`pin-entry ${pinned ? "active" : ""}`} onClick={() => void togglePin()} aria-label="主窗口置顶" aria-pressed={pinned} title={pinned ? "已置顶 · 点击取消" : "置顶 · 让幕间留在其他窗口上方"}><PinIcon size={17} /></button>
          <button
            className={`update-entry ${pendingUpdate ? "is-ready has-pending" : ""} ${["checking", "downloading", "installing"].includes(updates.status.phase) ? "is-busy" : ""}`}
            onClick={updates.activate}
            disabled={updates.status.phase === "installing"}
            aria-label={updateActionLabel(updates.status)}
            title={updateActionLabel(updates.status)}
          >
            <UpdateIcon size={18} />
            {pendingUpdate && <i className="update-dot" aria-hidden="true" />}
          </button>
          <button className="floating-entry" onClick={() => void enterFloating()} aria-label="悬浮字幕" title="悬浮字幕 · 置顶显示在其他窗口之上（Ctrl + Alt + B 返回）"><CaptionIcon size={18} /></button>
        </nav>
        <WindowControls onMinimize={minimize} onMaximize={maximize} onClose={close} />
      </header>

      <div className={`caption-stage ${captionLines ? "has-caption" : ""}`} aria-live={playback.playing && scrub === null ? "off" : "polite"} aria-atomic="true">
        {captionLines && (
          <button
            type="button"
            className={`caption-card ${playback.sentenceLoop.active ? "is-looping" : ""}`}
            key={previewCaption ? `preview-${scrub}` : `cue-${playback.caption?.startMs}`}
            disabled={scrub !== null}
            aria-pressed={playback.sentenceLoop.active}
            aria-label={playback.sentenceLoop.active ? `${captionLines.join(" ")}。这一句正在循环，点击取消循环` : `${captionLines.join(" ")}。点击循环这一句`}
            title={playback.sentenceLoop.active ? "正在循环这一句 · 点击或按 S 取消" : "点一下，或按 S，把这一句留在耳边"}
            onClick={() => { void playbackAction("toggle_sentence_loop"); }}
          >
            {captionLines.map((line, index) => <span className="caption-line" key={index}>{line}</span>)}
            {playback.sentenceLoop.active && (
              <span className="caption-loop-mark" aria-hidden="true">
                {playback.sentenceLoop.waiting
                  ? `第 ${playback.sentenceLoop.pass} / ${playback.sentenceLoop.repeats} 遍 · 停顿 ${(playback.sentenceLoop.waitingMs / 1000).toFixed(1)} 秒`
                  : `一句之间 · 第 ${playback.sentenceLoop.pass} / ${playback.sentenceLoop.repeats} 遍`}
              </span>
            )}
          </button>
        )}
      </div>

      <div className="quiet-progress" aria-hidden="true">
        <i style={{ width: `${progress}%` }} />
      </div>

      {scrub !== null && (
        <div className="scrub-hint" role="status">
          <span>定位预览</span>
          <strong>{formatTime(scrub)}</strong>
          <i>松开后跳转</i>
        </div>
      )}

      {playback.phase === "error" && (
        <div className="playback-error" role="alert">
          <div><strong>这一首没有播放出来</strong><p>{playback.error}</p></div>
          <div className="error-actions">
            <button className="solid-small" onClick={() => void playbackAction("toggle_play")}>再试一次</button>
            <button className="quiet-small" onClick={() => setDrawer("tracks")}>换一首</button>
          </div>
        </div>
      )}
      {playback.audioRecovering && !playback.error && (
        <div className="playback-recovering" role="status" aria-live="polite">
          <strong>声音暂歇，正在等音频设备回来</strong>
          <p>接回耳机或扬声器，或切回可用的播放设备后，会从这个位置自动继续。</p>
        </div>
      )}
      {playback.storageWarning && <div className="notice storage-warning" role="alert"><span>{playback.storageWarning}</span></div>}

      <Transport
        work={work}
        track={track}
        playback={playback}
        scrub={scrub}
        onScrubChange={changeScrub}
        onScrubStart={startScrub}
        onScrubEnd={() => { void commitScrub(); }}
        volumeDraft={volumeDraft}
        onVolume={(value) => { void changeVolume(value); }}
        onVolumeDone={() => setVolumeDraft(null)}
        onHeight={setDockHeight}
        onTone={(tone) => { void playbackAction("set_tone", { tone }); }}
      />

      {drawer && (
        <Drawer
          key={drawer}
          initialTab={drawer}
          library={library}
          playback={playback}
          currentWork={work}
          currentTrack={track}
          working={working}
          notes={notes}
          journal={journal}
          preferences={preferences}
          onAutoOrganize={(enabled) => { void changeAutoOrganize(enabled); }}
          onDeleteWork={deleteWork}
          onSnapshot={applySnapshot}
          onJumped={(snapshot) => { applySnapshot(snapshot); setDrawer(null); }}
          onSentence={(value) => { void changeSentence(value); }}
          onGlow={(enabled, intensity) => { void changeGlow(enabled, intensity); }}
          onRelief={(enabled, depth) => { void changeRelief(enabled, depth); }}
          onTone={(tone) => { void playbackAction("set_tone", { tone }); }}
          onPostcard={setPostcardNote}
          onClose={() => setDrawer(null)}
          onSelectTrack={(id) => void selectTrack(id)}
          onSelectWork={(id) => void selectWork(id)}
          onSelectArt={(art) => void selectArt(art)}
          onNudgeOffset={(deltaMs) => { void subtitleAction("nudge_offset", { deltaMs }); }}
          onResetOffset={() => { void subtitleAction("reset_offset"); }}
          onChooseSubtitle={() => void chooseSubtitle()}
          onChoose={() => void chooseFolder()}
          onRescan={() => void rescan()}
        />
      )}

      <TransferLayer library={library} open={transferOpen} onOpenChange={setTransferOpen} onOpenLibrary={() => setDrawer("library")} onNotice={setNotice} onSummaryChange={setTransferSummary} />
      {classicalShelfView}
      {notice && <div className="notice" role="status"><span>{notice}</span><button onClick={() => setNotice(null)} aria-label="关闭提示"><CloseIcon size={15} /></button></div>}
      <UpdateBanner status={updates.status} onInstall={() => { void updates.installNow(); }} onRetry={updates.retry} onDismiss={updates.dismiss} />
      {postcardNote && <PostcardStudio note={postcardNote} onClose={() => setPostcardNote(null)} />}
      {closePromptView}
    </div>
  );
}
