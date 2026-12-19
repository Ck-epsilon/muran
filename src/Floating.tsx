import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
} from "react";
import type { Playback, Snapshot, Work } from "./types";
import { NextIcon, PauseIcon, PlayIcon, PreviousIcon, errorText, formatTime, titleGlyph } from "./ui";

function CaptionOverlay({ playback }: { playback: Playback }) {
  const captionRef = useRef<HTMLDivElement>(null);
  const lines = playback.error ? ["这一幕暂时没有声音"] : playback.caption?.lines ?? [];
  const captionKey = lines.join("\n");

  const startDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    void getCurrentWindow()
      .startDragging()
      .catch((error) => console.error(error));
  };

  // The native overlay is much larger than its text. Report the actual line
  // boxes (plus room for the soft shadow), so Windows ignores the pointer on
  // all transparent margins and allows clicks to reach the app underneath.
  useLayoutEffect(() => {
    let cancelled = false;
    const report = () => {
      if (cancelled) return;
      const caption = captionRef.current;
      const bounds =
        playback.windowMode === "floating" && caption
          ? Array.from(caption.querySelectorAll("p"), (line) => {
              const rect = line.getBoundingClientRect();
              const room = 40;
              return [rect.left - room, rect.top - room, rect.right + room, rect.bottom + room];
            })
          : null;
      void invoke("set_floating_hit_area", { bounds }).catch((error) =>
        console.error("floating hit area", error),
      );
    };
    report();
    const observer = captionRef.current ? new ResizeObserver(report) : null;
    if (observer && captionRef.current) observer.observe(captionRef.current);
    window.addEventListener("resize", report);
    void document.fonts?.ready.then(report);
    return () => {
      cancelled = true;
      observer?.disconnect();
      window.removeEventListener("resize", report);
    };
  }, [captionKey, playback.windowMode]);

  return (
    <div className="floating-root">
      {lines.length > 0 && (
        <div
          ref={captionRef}
          className="floating-caption"
          onPointerDown={startDrag}
          aria-live={playback.playing ? "off" : "polite"}
          aria-atomic="true"
        >
          {lines.map((line, index) => (
            <p key={`${playback.caption?.startMs}-${index}`}>{line}</p>
          ))}
        </div>
      )}
    </div>
  );
}

function SillArtwork({ work }: { work: Work | undefined }) {
  const [failed, setFailed] = useState(false);
  const artwork = work?.selectedArt ?? null;
  useEffect(() => setFailed(false), [artwork]);
  if (!artwork || failed || !work) {
    return (
      <div className="sill-art-fallback" aria-hidden="true">
        <span>{titleGlyph(work?.title ?? "幕")}</span>
        <i />
      </div>
    );
  }
  return (
    <img
      className="sill-art"
      src={convertFileSrc(artwork)}
      alt={work ? `${work.title} 的插画局部` : ""}
      draggable={false}
      onError={() => setFailed(true)}
    />
  );
}

function SillView({
  playback,
  snapshot,
  onPlayback,
}: {
  playback: Playback;
  snapshot: Snapshot;
  onPlayback: (playback: Playback) => void;
}) {
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const work = snapshot.library?.works.find((item) => item.id === playback.workId);
  const lines = playback.error ? ["这一幕暂时没有声音"] : playback.caption?.lines ?? [];
  const duration = Math.max(playback.durationMs, 1);
  const progress = Math.min(100, Math.max(0, (playback.positionMs / duration) * 100));
  const loop = playback.sentenceLoop;
  const resting = loop.active && loop.waiting;

  // An error is shown briefly on the sill itself; hovering never hides it.
  useEffect(() => {
    if (!problem) return;
    const timeout = window.setTimeout(() => setProblem(null), 4200);
    return () => window.clearTimeout(timeout);
  }, [problem]);

  const act = async (command: string, args?: Record<string, unknown>) => {
    if (busy) return;
    setBusy(true);
    try {
      onPlayback(await invoke<Playback>(command, args));
      setProblem(null);
    } catch (error) {
      setProblem(errorText(error));
    } finally {
      setBusy(false);
    }
  };

  const returnMain = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await invoke("exit_floating");
    } catch (error) {
      setProblem(errorText(error));
      setBusy(false);
    }
  };

  return (
    <div
      className="sill"
      style={{ "--sill-progress": `${progress}%` } as CSSProperties}
    >
      <div className="sill-visual">
        <SillArtwork work={work} />
        <div className="sill-shade" aria-hidden="true" />
        <div className="sill-brand" aria-hidden="true">
          <span>幕间</span><i>窗台</i>
        </div>
        <div className="sill-caption" aria-live={playback.playing ? "off" : "polite"}>
          {lines.length > 0 ? (
            lines.map((line, index) => <p key={index}>{line}</p>)
          ) : (
            <p className="sill-no-caption">{playback.error ? "这一幕暂时没有声音" : "此刻无字幕"}</p>
          )}
        </div>
        {loop.active && (
          <div className={`sill-loop ${resting ? "is-resting" : ""}`}>
            一句之间 · {loop.pass}/{loop.repeats}{resting ? " · 停顿" : ""}
          </div>
        )}
        <div className="sill-hover-controls" aria-label="窗台控制">
          <button
            type="button"
            onClick={() => void act("sentence_step", { delta: -1 })}
            disabled={busy || playback.phase === "error"}
            aria-label="上一句"
            title="上一句（Shift + PageUp）"
          >
            <PreviousIcon size={17} />
          </button>
          <button
            type="button"
            className="sill-play"
            onClick={() => void act("toggle_play")}
            aria-label={playback.playing ? "暂停" : "播放"}
            title={playback.playing ? "暂停" : "播放"}
          >
            {playback.playing ? <PauseIcon size={17} /> : <PlayIcon size={17} />}
          </button>
          <button
            type="button"
            onClick={() => void act("sentence_step", { delta: 1 })}
            disabled={busy || playback.phase === "error"}
            aria-label="下一句"
            title="下一句（Shift + PageDown）"
          >
            <NextIcon size={17} />
          </button>
          <button
            type="button"
            className="sill-return"
            onClick={() => void returnMain()}
            aria-label="返回主窗"
            title="返回主窗"
          >
            返回主窗
          </button>
        </div>
        {problem && <div className="sill-problem" role="status">{problem}</div>}
      </div>
      <div className="sill-progress" aria-label={`播放进度 ${Math.round(progress)}%`}>
        <i />
      </div>
      <div className="sill-time">
        <span>{work?.title ?? "幕间"}</span>
        <time>{formatTime(playback.positionMs)} / {formatTime(playback.durationMs)}</time>
      </div>
    </div>
  );
}

export default function Floating() {
  const [playback, setPlayback] = useState<Playback | null>(null);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    (async () => {
      try {
        unlisten = await listen<Playback>("playback", (event) => {
          if (!disposed) setPlayback(event.payload);
        });
        const initial = await invoke<Snapshot>("bootstrap");
        if (!disposed) {
          setPlayback(initial.playback);
          setSnapshot(initial);
        }
      } catch (error) {
        console.error(error);
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // The overlay survives several visits across modes. Fetch fresh artwork,
  // titles and preferences whenever this same webview is asked to become a
  // sill again; do not poll or keep reading during ordinary playback.
  const windowMode = playback?.windowMode;
  useEffect(() => {
    if (windowMode !== "sill") return;
    let disposed = false;
    void invoke<Snapshot>("bootstrap").then((fresh) => {
      if (disposed) return;
      setSnapshot(fresh);
      setPlayback(fresh.playback);
    }).catch((error) => console.error(error));
    return () => { disposed = true; };
  }, [windowMode]);

  if (!playback) return <div className="sill-boot" />;
  if (playback.windowMode === "sill" && snapshot) {
    return <SillView playback={playback} snapshot={snapshot} onPlayback={setPlayback} />;
  }
  if (playback.windowMode === "floating") return <CaptionOverlay playback={playback} />;
  return null;
}
