import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";
import goldbergCover from "./assets/classical/goldberg.png";
import coriolanCover from "./assets/classical/coriolan.png";
import peerGyntCover from "./assets/classical/peer-gynt.png";
import symphony40Cover from "./assets/classical/symphony-40.png";
import steppesCover from "./assets/classical/steppes.png";
import vltavaCover from "./assets/classical/vltava.png";
import schubert664Cover from "./assets/classical/schubert-664.png";
import americanQuartetCover from "./assets/classical/american-quartet.png";
import type { ClassicalCatalog, ClassicalEdition, ClassicalProgress, Library } from "./types";
import { ArrowIcon, CloseIcon, PlayIcon, errorText, formatTime } from "./ui";

const COVERS: Record<string, string> = {
  goldberg: goldbergCover,
  coriolan: coriolanCover,
  "peer-gynt": peerGyntCover,
  "symphony-40": symphony40Cover,
  steppes: steppesCover,
  vltava: vltavaCover,
  "schubert-664": schubert664Cover,
  "american-quartet": americanQuartetCover,
};

const MOVING = new Set<ClassicalProgress["phase"]>(["downloading", "finishing", "cancelling"]);

export function OpenScoresIcon({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.45" strokeLinecap="round" aria-hidden="true">
      <circle cx="12" cy="12" r="8.6" />
      <circle cx="12" cy="12" r="2.25" />
      <path d="M12 3.4v3.1M12 17.5v3.1M3.7 12h3.2M17.1 12h3.2" opacity=".6" />
      <path d="M6.1 6.1c1.1 1.1 2.2 1.8 3.4 2.4M17.9 17.9c-1.1-1.1-2.2-1.8-3.4-2.4" opacity=".32" />
    </svg>
  );
}

type Props = {
  open: boolean;
  library: Library | null;
  hasLibrary: boolean;
  onClose: () => void;
  onListen: (workId: string) => Promise<boolean>;
  onChooseRoot: () => Promise<void>;
  arrival: string | null;
  onArrivalConsumed: () => void;
};

function durationLabel(milliseconds: number) {
  const minutes = Math.round(milliseconds / 60_000);
  const hours = Math.floor(minutes / 60);
  return hours > 0 ? `${hours} 小时 ${minutes % 60} 分` : `${minutes} 分钟`;
}

function sizeLabel(bytes: number) {
  return `${(bytes / 1_048_576).toFixed(1)} MiB`;
}

function phaseLine(progress: ClassicalProgress) {
  if (progress.phase === "finishing") return "收好了每一轨。正在把封套和来历一起放好。";
  if (progress.phase === "cancelling") return "正在收起还没走完的片段。";
  const percent = Math.min(100, Math.floor((progress.bytesDone / Math.max(1, progress.totalBytes)) * 100));
  return progress.tracksDone >= progress.totalTracks
    ? `最后一轨已收全 · ${percent}%`
    : `已收好 ${progress.tracksDone} / ${progress.totalTracks} 轨 · ${percent}%`;
}

type CardProps = {
  edition: ClassicalEdition;
  index: number;
  progress: ClassicalProgress | null;
  anyMoving: boolean;
  startingId: string | null;
  actionError: string | null;
  choosingRoot: boolean;
  hasLibrary: boolean;
  onStart: (edition: ClassicalEdition) => void;
  onCancel: (editionId: string) => void;
  onListen: (edition: ClassicalEdition) => void;
  onChooseRoot: () => void;
};

function EditionCard({
  edition,
  index,
  progress,
  anyMoving,
  startingId,
  actionError,
  choosingRoot,
  hasLibrary,
  onStart,
  onCancel,
  onListen,
  onChooseRoot,
}: CardProps) {
  const handle = progress?.editionId === edition.id ? progress : null;
  const moving = Boolean(handle && MOVING.has(handle.phase));
  const installed = Boolean(edition.installedWorkId);
  const starting = startingId === edition.id;
  const otherMoving = anyMoving && !moving;
  const percent = handle ? Math.min(100, Math.floor((handle.bytesDone / Math.max(1, handle.totalBytes)) * 100)) : 0;

  let action;
  if (installed) {
    action = (
      <button type="button" className="classical-action classical-action-go" data-action="listen" onClick={() => onListen(edition)} aria-label={`去听《${edition.titleZh}》`}>
        <PlayIcon size={14} />
        <span>去听</span>
        <small lang="en">Play</small>
      </button>
    );
  } else if (moving) {
    const stopping = handle?.phase === "cancelling";
    action = (
      <button type="button" className="classical-action classical-action-stop" data-action="cancel" disabled={stopping || handle?.phase === "finishing"} onClick={() => onCancel(edition.id)}>
        <span>{stopping ? "正在停下…" : handle?.phase === "finishing" ? "就快落座…" : "停下"}</span>
        {!stopping && handle?.phase !== "finishing" && <small lang="en">Stop</small>}
      </button>
    );
  } else if (!hasLibrary) {
    action = (
      <button type="button" className="classical-action classical-action-invite" data-action="choose-root" disabled={choosingRoot} onClick={onChooseRoot}>
        <span>{choosingRoot ? "正在打开…" : "先选个聆听文件夹"}</span>
        {!choosingRoot && <ArrowIcon size={15} />}
      </button>
    );
  } else {
    action = (
      <button type="button" className="classical-action classical-action-invite" data-action="install" disabled={anyMoving || Boolean(startingId)} onClick={() => onStart(edition)} title={otherMoving ? "让正在入馆的那一张先落座。" : undefined}>
        <span>{starting ? "正在叩门…" : handle?.phase === "failed" ? "接着请进来" : "请进馆藏"}</span>
        {!starting && <ArrowIcon size={15} />}
        {!starting && <small lang="en">{handle?.phase === "failed" ? "Keep going" : "Take it home"}</small>}
      </button>
    );
  }

  return (
    <article className={`classical-card ${installed ? "is-home" : ""} ${moving ? "is-moving" : ""}`} data-edition-id={edition.id}>
      <div className="classical-cover-column">
        <div className="classical-cover-wrap">
          <img className="classical-cover" src={COVERS[edition.id]} alt="" width={800} height={800} draggable={false} loading={index < 2 ? "eager" : "lazy"} decoding="async" />
          <span className="classical-number" aria-hidden="true">{String(index + 1).padStart(2, "0")}</span>
        </div>
        {installed && <span className="classical-home-seal">已入席<span lang="en">IN THE ROOM</span></span>}
      </div>
      <div className="classical-copy">
        <p className="classical-overline"><span>{edition.composerEn}</span><i aria-hidden="true" /><span>{edition.year}</span></p>
        <h3>{edition.titleZh}</h3>
        <p className="classical-title-en" lang="en">{edition.titleEn}</p>
        <p className="classical-performer">{edition.performer}<span> · {edition.roleZh} / {edition.roleEn}</span></p>
        <p className="classical-tagline">{edition.taglineZh}</p>
        <p className="classical-tagline-en" lang="en">{edition.taglineEn}</p>
        <div className="classical-meta">
          <span>{edition.trackCount} 轨</span><i aria-hidden="true" /><span>{durationLabel(edition.totalDurationMs)}</span><i aria-hidden="true" /><span>{sizeLabel(edition.totalBytes)}</span>
          <b className="classical-license" title={`许可：${edition.license}`}>{edition.license}</b>
        </div>
        <div className="classical-action-row">{action}</div>

        {moving && handle && (
          <div className="classical-download" aria-live="polite">
            <div
              className="classical-progress-track"
              role="progressbar"
              aria-label={`《${edition.titleZh}》入馆进度`}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={percent}
              aria-valuetext={`已收好 ${handle.tracksDone} / ${handle.totalTracks} 轨，${percent}%`}
            >
              <i style={{ width: `${handle.phase === "finishing" ? 100 : percent}%` }} />
            </div>
            <p className="classical-phase">{handle.phase === "cancelling" ? "正在停下…" : phaseLine(handle)}</p>
            {handle.phase === "downloading" && handle.currentTitle && <p className="classical-current">此刻在收：<span>{handle.currentTitle}</span></p>}
          </div>
        )}
        {!moving && handle?.phase === "cancelled" && <p className="classical-note" role="status">已停在门外。下一次，从第一声重新请进。<small lang="en">Stopped at the door. Next time, begin from the first note.</small></p>}
        {!moving && handle?.phase === "failed" && (
          <div className="classical-error" role="alert">
            <strong>这一程没能走完。</strong>
            <p>{handle.error}</p>
          </div>
        )}
        {actionError && !moving && <p className="classical-action-error" role="alert">{actionError}</p>}

        <div className="classical-disclosures">
          <details className="classical-tracks">
            <summary><span>曲目</span><b>{edition.trackCount}</b></summary>
            <ul>
              {edition.tracks.map((track) => (
                <li key={track.filename}><span>{track.title}</span><time>{formatTime(track.durationMs)}</time></li>
              ))}
            </ul>
          </details>
          <details className="classical-source">
            <summary><span>来源与许可</span><b>{edition.source}</b></summary>
            <dl>
              <div><dt>录音 / Recording</dt><dd>{edition.recordingZh} · {edition.year}</dd></div>
              <div><dt>演奏 / Performer</dt><dd>{edition.performer} · {edition.roleZh} / {edition.roleEn}</dd></div>
              <div><dt>许可 / License</dt><dd>{edition.license}</dd></div>
              <div><dt>来源 / Source</dt><dd>{edition.source} · Internet Archive</dd></div>
            </dl>
            <p>{edition.rightsNote}</p>
            <p lang="en">{edition.rightsNoteEn}</p>
            <div className="classical-provenance">
              <b>收到的文件 / File received</b>
              <p>{edition.transferNoteZh}</p>
              <p lang="en">{edition.transferNoteEn}</p>
            </div>
            <code title="来源条目编号">{edition.itemId}</code>
            <code title={edition.sourcePageUrl}>{edition.sourcePageUrl.replace(/^https?:\/\//, "")}</code>
            <code title={edition.licenseUrl}>{edition.licenseUrl.replace(/^https?:\/\//, "")}</code>
            <p className="classical-source-sleeve">封套为幕间为这张唱片原创绘制，并非历史原版封面。<span lang="en">The sleeve is original abstract artwork drawn for Muran, not the original release cover.</span></p>
          </details>
        </div>
      </div>
    </article>
  );
}

export default function ClassicalShelf({ open, library, hasLibrary, onClose, onListen, onChooseRoot, arrival, onArrivalConsumed }: Props) {
  const [catalog, setCatalog] = useState<ClassicalCatalog | null>(null);
  const [progress, setProgress] = useState<ClassicalProgress | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const [startingId, setStartingId] = useState<string | null>(null);
  const [actionError, setActionError] = useState<{ editionId: string; message: string } | null>(null);
  const [choosingRoot, setChoosingRoot] = useState(false);
  const dialogRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  const onListenRef = useRef(onListen);
  const onArrivalConsumedRef = useRef(onArrivalConsumed);
  const progressRevision = useRef(0);
  onCloseRef.current = onClose;
  onListenRef.current = onListen;
  onArrivalConsumedRef.current = onArrivalConsumed;

  const librarySignature = library
    ? `${library.root}\u001d${library.works.map((work) => `${work.id}:${work.title}:${work.selectedArt ?? ""}:${work.tracks.length}`).join("\u001e")}`
    : "";
  const totalTracks = catalog?.editions.reduce((sum, edition) => sum + edition.trackCount, 0) ?? 0;
  const active = progress && MOVING.has(progress.phase) ? progress : null;

  useEffect(() => {
    if (!open) return;
    openerRef.current = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null;
    const timer = window.setTimeout(() => closeRef.current?.focus(), 0);
    return () => {
      window.clearTimeout(timer);
      const opener = openerRef.current;
      openerRef.current = null;
      if (opener?.isConnected && opener !== document.body) opener.focus();
      else document.querySelector<HTMLElement>(".room .classical-entry")?.focus();
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    let disposed = false;
    invoke<ClassicalCatalog>("classical_catalog").then((next) => {
      if (disposed) return;
      setCatalog(next);
      setLoadError(null);
    }).catch((error) => {
      if (!disposed && !catalog) setLoadError(errorText(error));
    });
    return () => { disposed = true; };
  }, [open, reload, librarySignature]);

  useEffect(() => {
    if (!open) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    let heard = false;
    void (async () => {
      try {
        const stop = await listen<ClassicalProgress>("classical-progress", (event) => {
          if (disposed) return;
          heard = true;
          const next = event.payload;
          progressRevision.current += 1;
          setProgress(next);
        });
        if (disposed) { stop(); return; }
        unlisten = stop;
        const revision = progressRevision.current;
        const current = await invoke<ClassicalProgress | null>("classical_progress");
        if (!disposed && !heard && progressRevision.current === revision) {
          progressRevision.current += 1;
          setProgress(current);
        }
      } catch (error) {
        console.error("open classical progress listener", error);
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [open]);

  useEffect(() => {
    if (!open || !arrival) return;
    const workId = arrival;
    onArrivalConsumedRef.current();
    setActionError(null);
    void onListenRef.current(workId).then((started) => {
      if (!started) setActionError({ editionId: "", message: "唱片已经入席，但声音还没接上。点“去听”，或到曲目台看看。" });
    }).catch((error) => {
      setActionError({ editionId: "", message: errorText(error) });
    });
  }, [arrival, open]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      event.stopPropagation();
      if (event.key === "Escape") {
        event.preventDefault();
        onCloseRef.current();
        return;
      }
      if (event.key !== "Tab") return;
      const dialog = dialogRef.current;
      if (!dialog) return;
      const focusable = Array.from(dialog.querySelectorAll<HTMLElement>('button:not(:disabled), summary, a[href], [tabindex]:not([tabindex="-1"])'))
        .filter((element) => element.getClientRects().length > 0 && element.getAttribute("aria-hidden") !== "true");
      if (focusable.length === 0) return;
      const first = focusable[0];
      const last = focusable[focusable.length - 1];
      const current = document.activeElement;
      if (event.shiftKey && (current === first || !dialog.contains(current))) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && (current === last || !dialog.contains(current))) {
        event.preventDefault();
        first.focus();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open]);

  if (!open) return null;

  const start = async (edition: ClassicalEdition) => {
    if (startingId) return;
    setStartingId(edition.id);
    setActionError(null);
    try {
      const revision = progressRevision.current;
      const next = await invoke<ClassicalProgress>("classical_start", { editionId: edition.id });
      if (progressRevision.current === revision) {
        progressRevision.current += 1;
        setProgress(next);
      }
    } catch (error) {
      setActionError({ editionId: edition.id, message: errorText(error) });
    } finally {
      setStartingId(null);
    }
  };

  const cancel = async (editionId: string) => {
    if (!active || active.editionId !== editionId || active.phase === "cancelling") return;
    setActionError(null);
    try {
      const revision = progressRevision.current;
      const next = await invoke<ClassicalProgress>("classical_cancel", { editionId });
      if (progressRevision.current === revision) {
        progressRevision.current += 1;
        setProgress(next);
      }
    } catch (error) {
      setActionError({ editionId, message: errorText(error) });
    }
  };

  const listenTo = async (edition: ClassicalEdition) => {
    if (!edition.installedWorkId) return;
    setActionError(null);
    try {
      const started = await onListenRef.current(edition.installedWorkId);
      if (!started) setActionError({ editionId: edition.id, message: "唱片在馆里，声音还没接上。再按一次“去听”，或打开曲目台看看。" });
    } catch (error) {
      setActionError({ editionId: edition.id, message: errorText(error) });
    }
  };

  const chooseRoot = async () => {
    if (choosingRoot) return;
    setChoosingRoot(true);
    setActionError(null);
    try {
      await onChooseRoot();
      setReload((value) => value + 1);
    } catch (error) {
      setActionError({ editionId: "", message: errorText(error) });
    } finally {
      setChoosingRoot(false);
    }
  };

  return (
    <div
      className="classical-layer"
      role="presentation"
      onMouseDown={(event) => { if (event.target === event.currentTarget) onCloseRef.current(); }}
    >
      <section ref={dialogRef} className="classical-sheet" role="dialog" aria-modal="true" aria-labelledby="classical-title" aria-describedby="classical-lead">
        <header className="classical-sheet-head">
          <span className="classical-mark"><OpenScoresIcon size={19} /><span>幕间 · 开放古典</span><small>OPEN SCORES</small></span>
          <button ref={closeRef} type="button" className="classical-close" onClick={() => onCloseRef.current()} aria-label="合上开放古典" title="合上唱片册（Esc）"><CloseIcon size={18} /></button>
        </header>
        <div className="classical-scroll">
          <div className="classical-hero">
            <p className="classical-kicker"><span>第一册</span><i aria-hidden="true" /><span>VOL. I</span><i aria-hidden="true" /><span>OPEN SCORES</span></p>
            <h2 id="classical-title">门开了，<em>进来听。</em></h2>
            <p className="classical-lead" id="classical-lead">
              {catalog ? `${catalog.editions.length} 张唱片，${totalTracks} 段开放录音。` : "开放录音，整张请进馆藏。"}
              <span>没有会员，没有试听，没有暗门。</span>
            </p>
            <p className="classical-lead-en" lang="en">Eight albums. Fifty recordings in the open.<br />No paywall. No trial. No catch.</p>
            <div className="classical-hero-rule" aria-hidden="true"><i /><span>请一张一张地，把自由带回家。</span><i /></div>
          </div>

          {loadError && (
            <div className="classical-load-error" role="alert">
              <div><strong>唱片册没有翻开。</strong><p>{loadError}</p></div>
              <button type="button" onClick={() => { setLoadError(null); setReload((value) => value + 1); }}>再翻一次</button>
            </div>
          )}
          {!catalog && !loadError && (
            <div className="classical-loading" role="status"><i aria-hidden="true" /><span>正在打开唱片柜…</span></div>
          )}
          {actionError && actionError.editionId === "" && <p className="classical-global-error" role="alert">{actionError.message}</p>}
          {catalog && (
            <div className="classical-list">
              {catalog.editions.map((edition, index) => (
                <EditionCard
                  key={edition.id}
                  edition={edition}
                  index={index}
                  progress={progress}
                  anyMoving={Boolean(active)}
                  startingId={startingId}
                  actionError={actionError?.editionId === edition.id ? actionError.message : null}
                  choosingRoot={choosingRoot}
                  hasLibrary={hasLibrary}
                  onStart={(item) => void start(item)}
                  onCancel={(id) => void cancel(id)}
                  onListen={(item) => void listenTo(item)}
                  onChooseRoot={() => void chooseRoot()}
                />
              ))}
            </div>
          )}
          <footer className="classical-colophon">
            <span className="classical-colophon-mark" aria-hidden="true">M</span>
            <p>封套由幕间原创绘制。唱片入馆，就归你的耳朵。</p>
            <p lang="en">Original sleeves by Muran. Once home, the music is yours to keep.</p>
          </footer>
        </div>
      </section>
    </div>
  );
}
