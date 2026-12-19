import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { paintPostcard, postcardPng } from "./postcard";
import type { Annotation } from "./types";
import { CloseIcon, PictureIcon, errorText, formatTime } from "./ui";

export default function PostcardStudio({
  note,
  onClose,
}: {
  note: Annotation;
  onClose: () => void;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const saveRef = useRef<HTMLButtonElement>(null);
  const wasSaving = useRef(false);
  const [phase, setPhase] = useState<"painting" | "ready" | "error">("painting");
  const [size, setSize] = useState<{ width: number; height: number } | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    closeRef.current?.focus();
  }, []);
  useEffect(() => {
    if (saving) {
      wasSaving.current = true;
    } else if (wasSaving.current) {
      // The native save dialog returns focus to the WebView document, not to
      // this modal. Restore it so Escape and the Tab trap keep working.
      wasSaving.current = false;
      saveRef.current?.focus();
    }
  }, [saving]);

  useEffect(() => {
    let alive = true;
    setPhase("painting");
    setSize(null);
    setProblem(null);
    setMessage(null);
    const canvas = canvasRef.current;
    if (!canvas) return;
    void paintPostcard(canvas, note)
      .then((dimensions) => {
        if (!alive) return;
        setSize(dimensions);
        setPhase("ready");
      })
      .catch((error) => {
        if (!alive) return;
        setProblem(errorText(error));
        setPhase("error");
      });
    return () => { alive = false; };
  }, [note, attempt]);

  const save = async () => {
    const canvas = canvasRef.current;
    if (!canvas || phase !== "ready" || saving) return;
    setSaving(true);
    setProblem(null);
    try {
      const png = await postcardPng(canvas);
      const saved = await invoke<boolean>("export_postcard", { pngBase64: png });
      setMessage(saved ? "明信片已保存到你选择的位置。" : "已取消，没有写入文件。");
    } catch (error) {
      setProblem(errorText(error));
    } finally {
      setSaving(false);
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (!saving) onClose();
      return;
    }
    if (event.key !== "Tab") return;
    const focusable = Array.from(
      dialogRef.current?.querySelectorAll<HTMLElement>("button:not([disabled]), [tabindex]:not([tabindex='-1'])") ?? [],
    ).filter((element) => element.offsetParent !== null);
    if (focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  return (
    <div className="postcard-layer" role="presentation">
      <div className="postcard-backdrop" aria-hidden="true" onPointerDown={() => { if (!saving) onClose(); }} />
      <div
        className="postcard-studio"
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="postcard-title"
        onKeyDown={onKeyDown}
      >
        <header>
          <div>
            <p><PictureIcon size={15} /> 留声旁注 · 明信片</p>
            <h2 id="postcard-title">{note.trackTitle}</h2>
            <span>{note.day} · {formatTime(note.positionMs)}</span>
          </div>
          <button ref={closeRef} type="button" className="postcard-close" onClick={onClose} disabled={saving} aria-label="关闭明信片预览">
            <CloseIcon size={18} />
          </button>
        </header>
        <div className="postcard-preview" aria-busy={phase === "painting"}>
          <canvas
            ref={canvasRef}
            className={phase === "ready" ? "is-ready" : ""}
            role="img"
            aria-label={`${note.workTitle}《${note.trackTitle}》的留声旁注明信片预览`}
          >
            留声旁注：{note.line} {note.note} {note.day} {formatTime(note.positionMs)}
          </canvas>
          {phase === "painting" && <div className="postcard-pending"><span /><p>正在把这一刻，排成一张明信片…</p></div>}
          {phase === "error" && (
            <div className="postcard-failure" role="alert">
              <PictureIcon size={31} />
              <p>{problem}</p>
              <button type="button" className="quiet-small" onClick={() => setAttempt((value) => value + 1)}>重试画面</button>
            </div>
          )}
        </div>
        <footer>
          <p>插画局部、字幕、时间与旁注会一起写进静态 PNG。它只留在本机，保存位置由你选。</p>
          {size && <small>{size.width} × {size.height} px · PNG</small>}
          {problem && phase === "ready" && <div className="postcard-error" role="alert">{problem}</div>}
          {message && <div className="postcard-saved" role="status">{message}</div>}
          <div className="postcard-actions">
            <button type="button" className="quiet-small" onClick={onClose} disabled={saving}>先不做，回去听</button>
            <button ref={saveRef} type="button" className="solid-small" onClick={() => void save()} disabled={phase !== "ready" || saving}>
              {saving ? "等待保存位置…" : "选择位置，保存 PNG…"}
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}
