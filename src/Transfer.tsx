import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState, type CSSProperties, type FormEvent, type KeyboardEvent as ReactKeyboardEvent } from "react";
import type { Library, TransferInspection, TransferStatus, TransferSummary, TransferTask } from "./types";
import { ArrowIcon, CloseIcon, InboxIcon, errorText } from "./ui";

type Props = {
  library: Library | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onOpenLibrary: () => void;
  onNotice: (message: string | null) => void;
  onSummaryChange: (summary: TransferSummary) => void;
};

const LIVE: TransferStatus[] = ["downloading", "pausing", "cancelling"];

function isLive(status: TransferStatus) {
  return LIVE.includes(status);
}

// Backend status owns this distinction. Done and cancelled cards only carry
// an error when cleanup itself failed; failed and paused cards remain
// transferable. Never infer capability from words in a server/path message.
function cleanupOnly(task: TransferTask) {
  return (task.status === "done" || task.status === "cancelled") && Boolean(task.error);
}

function formatBytes(bytes: number) {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${units[unit]}`;
}

function formatSpeed(bytes: number) {
  return bytes > 0 ? `${formatBytes(bytes)}/s` : "";
}

function extrasText(extras: TransferInspection["options"][number]["extras"]) {
  const parts = [
    extras.images > 0 ? `${extras.images} 张插画` : "",
    extras.subtitles > 0 ? `${extras.subtitles} 份字幕` : "",
    extras.documents > 0 ? `${extras.documents} 份文字资料` : "",
  ].filter(Boolean);
  return parts.length > 0 ? `随附 ${parts.join(" · ")}` : "公开目录没有另附字幕、插画或文字资料";
}

function percentOf(task: TransferTask) {
  if (task.status === "done") return 100;
  if (task.totalBytes <= 0) return 0;
  return Math.min(100, Math.max(0, Math.floor((task.doneBytes / task.totalBytes) * 100)));
}

function droppedText(data: DataTransfer) {
  const read = (type: string) => {
    try {
      return data.getData(type) ?? "";
    } catch {
      return "";
    }
  };
  return [read("text/uri-list"), read("DownloadURL"), read("text/plain"), read("text/html")]
    .filter(Boolean)
    .join("\n");
}

function canCarryLink(types: readonly string[] | DOMStringList | undefined) {
  if (!types) return false;
  const list = Array.from(types);
  return list.some((type) => ["text/uri-list", "text/plain", "text/html", "DownloadURL"].includes(type));
}

function TaskRow({
  task,
  onPause,
  onResume,
  onCancel,
  onDismiss,
  onLibrary,
  pendingAction,
}: {
  task: TransferTask;
  onPause: (id: string) => void;
  onResume: (id: string) => void;
  onCancel: (id: string) => void;
  onDismiss: (id: string) => void;
  onLibrary: () => void;
  pendingAction: string | null;
}) {
  const percent = percentOf(task);
  const status = task.status;
  const done = status === "done";
  const assembling = status === "downloading" && task.phase === "finishing";
  const onlyCleanup = cleanupOnly(task);
  const label =
    pendingAction ??
    (status === "downloading"
      ? assembling
        ? "正在收尾入馆"
        : task.speedBps > 0
          ? `正在收 · ${formatSpeed(task.speedBps)}`
          : task.connections > 0
            ? "已连上，等下一份文件"
            : "正在等文件服务器回应"
      : status === "pausing"
        ? "正在停下"
        : status === "paused"
          ? "已暂停，可以接着收"
          : status === "failed"
            ? "停在了半路"
            : status === "cancelling"
              ? "正在取消"
              : status === "cancelled"
                ? task.error
                  ? "已取消，临时文件待清理"
                  : "已取消，没有留下半成品"
                : "已经收进馆藏");
  const fileName = task.currentFile?.split("/").pop() ?? null;
  return (
    <article className="transfer-task" data-status={status} data-transfer-id={task.id} aria-label={`${task.title}，${label}`}>
      <div className="transfer-task-head">
        <span className="transfer-task-mark" aria-hidden="true"><i /></span>
        <div className="transfer-task-copy">
          <strong title={task.title}>{task.title}</strong>
          <span>
            {task.workId} · {task.optionLabel} · {task.audioFiles} 首音频
            {task.supplementaryFiles > 0 ? ` · ${task.supplementaryFiles} 份随附文件` : ""}
          </span>
        </div>
        <span className="transfer-task-percent">{percent}%</span>
      </div>
      <div className="transfer-progress" role="progressbar" aria-label="收件进度" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}>
        <i style={{ width: `${percent}%` }} />
      </div>
      <div className="transfer-task-readout">
        <span>{label}</span>
        <span>{formatBytes(task.doneBytes)} / {formatBytes(task.totalBytes)}</span>
      </div>
      {status === "downloading" && (task.peakBps > 0 || task.connections > 0) && (
        <div className="transfer-task-speed">
          {task.peakBps > 0 && <span>最高约 {formatSpeed(task.peakBps)}</span>}
          {task.connections > 0 && <span>{task.connections} 路并行</span>}
        </div>
      )}
      {status === "downloading" && (assembling
        ? <p className="transfer-task-file">文件已经收齐，正在替你放进馆藏…</p>
        : fileName && <p className="transfer-task-file" title={task.currentFile ?? undefined}>{task.filesDone} / {task.filesTotal} · {fileName}</p>)}
      {(status === "pausing" || status === "cancelling") && <p className="transfer-task-file">等手上的这一小段停稳…</p>}
      {task.error && status === "paused" && <p className="transfer-task-note" role="status">{task.error}</p>}
      {task.error && status !== "paused" && !onlyCleanup && status !== "done" && <p className="transfer-task-error" role="alert">{task.error}</p>}
      {task.error && (onlyCleanup || status === "done") && <p className="transfer-task-warning" role="status">{task.error}</p>}
      {done && (
        <p className="transfer-task-finished">
          {task.supplementaryFiles > 0
            ? `${task.audioFiles} 首音频、${task.supplementaryFiles} 份字幕 / 插画 / 资料都在「${task.folderName}」`
            : `${task.audioFiles} 首音频都在「${task.folderName}」`}
          {task.peakBps > 0 ? ` · 最高约 ${formatSpeed(task.peakBps)}` : ""}
        </p>
      )}
      <div className="transfer-task-actions">
        {status === "downloading" && <button type="button" className="transfer-button quiet" disabled={Boolean(pendingAction)} onClick={() => onPause(task.id)}>暂停</button>}
        {(status === "paused" || status === "failed") && <button type="button" className="transfer-button primary" disabled={Boolean(pendingAction)} onClick={() => onResume(task.id)}>{status === "paused" ? "接着收" : "再试一次"}</button>}
        {(status === "paused" || status === "failed") && <button type="button" className="transfer-button quiet" disabled={Boolean(pendingAction)} onClick={() => onCancel(task.id)}>取消</button>}
        {status === "downloading" && <button type="button" className="transfer-button quiet" disabled={Boolean(pendingAction)} onClick={() => onCancel(task.id)}>取消</button>}
        {status === "pausing" && <button type="button" className="transfer-button quiet" disabled={Boolean(pendingAction)} onClick={() => onCancel(task.id)}>取消</button>}
        {done && <button type="button" className="transfer-button primary" disabled={Boolean(pendingAction)} onClick={onLibrary}>看馆藏</button>}
        {done && <button type="button" className="transfer-button quiet" disabled={Boolean(pendingAction)} onClick={() => onDismiss(task.id)}>{onlyCleanup ? "重试清理" : "知道了"}</button>}
        {status === "cancelled" && <button type="button" className={`transfer-button ${onlyCleanup ? "primary" : "quiet"}`} disabled={Boolean(pendingAction)} onClick={() => onDismiss(task.id)}>{onlyCleanup ? "重试清理" : "知道了"}</button>}
      </div>
    </article>
  );
}

export default function TransferLayer({ library, open, onOpenChange, onOpenLibrary, onNotice, onSummaryChange }: Props) {
  const [tasks, setTasks] = useState<TransferTask[]>([]);
  const [inspection, setInspection] = useState<TransferInspection | null>(null);
  const [chosen, setChosen] = useState("");
  const [paste, setPaste] = useState("");
  const [inspecting, setInspecting] = useState(false);
  const [starting, setStarting] = useState(false);
  const [startError, setStartError] = useState<string | null>(null);
  const [dragActive, setDragActive] = useState(false);
  const [pending, setPending] = useState<Record<string, string>>({});

  const onOpenRef = useRef(onOpenChange);
  const onNoticeRef = useRef(onNotice);
  const onSummaryChangeRef = useRef(onSummaryChange);
  const onLibraryRef = useRef(onOpenLibrary);
  const libraryRef = useRef(library);
  const firstLoad = useRef(true);
  const receiveRef = useRef<(text: string) => void>(() => {});
  const inspectingRef = useRef(false);
  const pendingRef = useRef<Record<string, string>>({});
  const previousStatuses = useRef<Map<string, TransferStatus> | null>(null);
  const dialogRef = useRef<HTMLElement | null>(null);
  const dialogLayerRef = useRef<HTMLDivElement | null>(null);
  const dialogOpenerRef = useRef<HTMLElement | null>(null);
  const dialogWasOpen = useRef(false);
  onOpenRef.current = onOpenChange;
  onNoticeRef.current = onNotice;
  onSummaryChangeRef.current = onSummaryChange;
  onLibraryRef.current = onOpenLibrary;
  libraryRef.current = library;

  const busy = tasks.some((task) => isLive(task.status));

  const pull = async () => {
    const next = await invoke<TransferTask[]>("downloads");
    setTasks(next);
    return next;
  };

  useEffect(() => {
    let cancelled = false;
    const load = async () => {
      try {
        const next = await invoke<TransferTask[]>("downloads");
        if (cancelled) return;
        setTasks(next);
        if (firstLoad.current) {
          firstLoad.current = false;
          if (next.length > 0) onOpenRef.current(true);
        }
      } catch {
        // The initial bootstrap owns fatal errors; a missing shelf simply
        // retries on the next poll or action.
      }
    };
    void load();
    if (!busy) return () => { cancelled = true; };
    const timer = window.setInterval(load, 160);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [busy]);

  useEffect(() => {
    const summary: TransferSummary = { active: 0, stopping: 0, waiting: 0, finished: 0, total: 0 };
    for (const task of tasks) {
      if (task.status === "downloading") summary.active += 1;
      else if (task.status === "pausing" || task.status === "cancelling") summary.stopping += 1;
      else if (task.status === "done" && !task.error) summary.finished += 1;
      else summary.waiting += 1;
    }
    summary.total = summary.active + summary.stopping + summary.waiting + summary.finished;
    onSummaryChangeRef.current(summary);
  }, [tasks]);

  useEffect(() => {
    const previous = previousStatuses.current;
    previousStatuses.current = new Map(tasks.map((task) => [task.id, task.status]));
    if (!previous || open) return;
    const changed = tasks.filter((task) => {
      const before = previous.get(task.id);
      return before !== undefined && before !== task.status && (task.status === "done" || task.status === "failed");
    });
    if (changed.length === 0) return;
    const first = changed[0];
    const message = first.status === "done"
      ? first.error
        ? `《${first.title}》已经收进馆藏，临时文件还待清理。打开收件台可以重试清理。`
        : `《${first.title}》已经收进馆藏，可以听了。`
      : cleanupOnly(first)
        ? `《${first.title}》的临时文件还没清理干净。打开收件台可以重试清理。`
        : `《${first.title}》停在了半路。打开收件台可以再试一次。`;
    onNoticeRef.current(changed.length > 1 ? `${message}还有 ${changed.length - 1} 件收件有变化。` : message);
  }, [tasks, open]);

  async function inspectInput(raw: string) {
    if (inspectingRef.current) return;
    if (!raw.trim()) {
      onNoticeRef.current("先把 asmr.one 的作品页地址拖进来，或者粘贴到收件台。");
      return;
    }
    if (!libraryRef.current) {
      onNoticeRef.current("先选择一个聆听文件夹，再把 asmr.one 的作品地址拖进来。");
      return;
    }
    // Capture this before awaiting: the form is disabled while inspection is
    // in flight, so activeElement has already fallen back to <body> by then.
    const active = document.activeElement;
    dialogOpenerRef.current = active instanceof HTMLElement && active !== document.body ? active : null;
    inspectingRef.current = true;
    setInspecting(true);
    setStartError(null);
    try {
      const result = await invoke<TransferInspection>("download_inspect", { input: raw });
      if (!result.options.length) throw new Error("这部作品的目录里没有可选音频。");
      setInspection(result);
      setChosen(result.options[0].id);
      setStartError(null);
      setPaste("");
      onOpenRef.current(false);
    } catch (error) {
      onNoticeRef.current(errorText(error));
    } finally {
      inspectingRef.current = false;
      setInspecting(false);
    }
  }
  receiveRef.current = (text: string) => { void inspectInput(text); };

  useEffect(() => {
    let depth = 0;
    const enter = (event: DragEvent) => {
      const types = event.dataTransfer?.types;
      if (!canCarryLink(types)) return;
      event.preventDefault();
      depth += 1;
      setDragActive(true);
    };
    const over = (event: DragEvent) => {
      if (!event.dataTransfer) return;
      event.preventDefault();
      if (canCarryLink(event.dataTransfer.types)) {
        event.dataTransfer.dropEffect = "copy";
      }
    };
    const leave = () => {
      if (depth <= 0) return;
      depth -= 1;
      if (depth === 0) setDragActive(false);
    };
    const drop = (event: DragEvent) => {
      event.preventDefault();
      depth = 0;
      setDragActive(false);
      const data = event.dataTransfer;
      if (!data) return;
      const types = Array.from(data.types ?? []);
      if (types.includes("Files") && !canCarryLink(types)) {
        onNoticeRef.current("收件台只认 asmr.one 的作品地址，不收本地文件。");
        return;
      }
      const text = droppedText(data);
      if (!text.trim()) {
        onNoticeRef.current("没有读到链接。请拖作品页的地址，或点右上角收件，把地址粘贴进去。");
        return;
      }
      receiveRef.current(text);
    };
    const blur = () => { depth = 0; setDragActive(false); };
    window.addEventListener("dragenter", enter, true);
    window.addEventListener("dragover", over, true);
    window.addEventListener("dragleave", leave, true);
    window.addEventListener("drop", drop, true);
    window.addEventListener("dragend", blur, true);
    window.addEventListener("blur", blur);
    return () => {
      window.removeEventListener("dragenter", enter, true);
      window.removeEventListener("dragover", over, true);
      window.removeEventListener("dragleave", leave, true);
      window.removeEventListener("drop", drop, true);
      window.removeEventListener("dragend", blur, true);
      window.removeEventListener("blur", blur);
    };
  }, []);

  useEffect(() => {
    if (!inspection) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Tab") {
        const dialog = dialogRef.current;
        if (!dialog) return;
        const active = document.activeElement;
        if (active instanceof HTMLElement && dialog.contains(active)) return;
        // Starting disables every action, so the browser can drop focus to
        // <body>. Keep Tab inside the dialog even in that transient state.
        event.preventDefault();
        const first = dialog.querySelector<HTMLElement>(
          'button:not(:disabled), input:not(:disabled), [tabindex]:not([tabindex="-1"])',
        );
        (first ?? dialog).focus();
        return;
      }
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!starting) {
        setInspection(null);
        setStartError(null);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [inspection, starting]);

  useEffect(() => {
    if (!inspection) return;
    const layer = dialogLayerRef.current;
    const parent = layer?.parentElement;
    if (!layer || !parent) return;
    // Siblings include the player, drawer, notice and shelf. Make all of them
    // inert and hidden from assistive technology while the modal is present.
    const siblings = Array.from(parent.children).filter(
      (child): child is HTMLElement => child instanceof HTMLElement && child !== layer,
    );
    const previous = siblings.map((child) => ({
      child,
      inert: child.inert,
      hidden: child.getAttribute("aria-hidden"),
    }));
    for (const child of siblings) {
      child.inert = true;
      child.setAttribute("aria-hidden", "true");
    }
    return () => {
      for (const item of previous) {
        item.child.inert = item.inert;
        if (item.hidden === null) item.child.removeAttribute("aria-hidden");
        else item.child.setAttribute("aria-hidden", item.hidden);
      }
    };
  }, [inspection]);

  useEffect(() => {
    if (inspection && starting) dialogRef.current?.focus();
  }, [inspection, starting]);

  useEffect(() => {
    if (inspection) {
      dialogWasOpen.current = true;
      const chosenOption = dialogRef.current?.querySelector<HTMLElement>('[role="radio"][aria-checked="true"]');
      (chosenOption ?? dialogRef.current)?.focus();
      return;
    }
    if (!dialogWasOpen.current) return;
    dialogWasOpen.current = false;
    const opener = dialogOpenerRef.current;
    const fallback = document.getElementById("transfer-paste-input") ?? document.querySelector<HTMLElement>(".transfer-entry");
    if (opener?.isConnected && !opener.matches(":disabled") && !opener.closest("[inert]")) opener.focus();
    else fallback?.focus();
  }, [inspection]);

  function dialogKeys(event: ReactKeyboardEvent<HTMLElement>) {
    if (event.key !== "Tab") return;
    const focusable = Array.from(event.currentTarget.querySelectorAll<HTMLElement>(
      'button:not(:disabled), input:not(:disabled), [tabindex]:not([tabindex="-1"])',
    )).filter((element) => element.tabIndex >= 0);
    if (focusable.length === 0) {
      event.preventDefault();
      return;
    }
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    const active = document.activeElement;
    if (active === event.currentTarget || !event.currentTarget.contains(active)) {
      event.preventDefault();
      (event.shiftKey ? last : first).focus();
    } else if (event.shiftKey && active === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && active === last) {
      event.preventDefault();
      first.focus();
    }
  }

  function optionKeys(event: ReactKeyboardEvent<HTMLButtonElement>, index: number) {
    if (!inspection) return;
    const count = inspection.options.length;
    let next = -1;
    if (event.key === "ArrowDown" || event.key === "ArrowRight") next = (index + 1) % count;
    else if (event.key === "ArrowUp" || event.key === "ArrowLeft") next = (index - 1 + count) % count;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = count - 1;
    if (next < 0) return;
    event.preventDefault();
    setChosen(inspection.options[next].id);
    setStartError(null);
    event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus();
  }

  function setPendingAction(id: string, label: string | null) {
    if (label) pendingRef.current[id] = label;
    else delete pendingRef.current[id];
    setPending({ ...pendingRef.current });
  }

  async function act(id: string, label: string, action: () => Promise<unknown>) {
    if (pendingRef.current[id]) return;
    setPendingAction(id, label);
    try {
      await action();
      await pull();
    } catch (error) {
      onNoticeRef.current(errorText(error));
      try {
        await pull();
      } catch {
        // Keep the last truthful view if the manager cannot be reached.
      }
    } finally {
      setPendingAction(id, null);
      // The clicked action disappears or is replaced by its new state, and a
      // poll already in flight can briefly render that state once more. Keep
      // following the same card's first usable action until the update settles.
      const deadline = performance.now() + 500;
      let target: HTMLElement | null = null;
      const settle = () => {
        if (document.querySelector(".transfer-modal-layer")) return;
        const current = document.activeElement;
        const usable = current instanceof HTMLElement && current !== document.body && current.isConnected && !current.matches(":disabled");
        // If the person has deliberately moved to another control, leave it.
        if (usable && current !== target) return;
        const card = Array.from(document.querySelectorAll<HTMLElement>("[data-transfer-id]"))
          .find((element) => element.dataset.transferId === id);
        if (!card) {
          (document.getElementById("transfer-paste-input") ?? document.querySelector<HTMLElement>(".transfer-entry"))?.focus();
          return;
        }
        const next = card.querySelector<HTMLElement>(".transfer-task-actions button:not(:disabled)");
        if (next) {
          if (current !== next) next.focus();
          target = next;
        }
        if (performance.now() < deadline) window.setTimeout(settle, 24);
      };
      window.requestAnimationFrame(settle);
    }
  }

  const pause = (id: string) => { void act(id, "正在暂停…", () => invoke("download_pause", { id })); };
  const resume = (id: string) => { void act(id, "正在接着收…", () => invoke("download_resume", { id })); };
  const cancel = (id: string) => { void act(id, "正在取消…", () => invoke("download_cancel", { id })); };
  const dismiss = (id: string) => {
    void act(id, "正在清理…", async () => {
      await invoke("download_dismiss", { id });
      setTasks((previous) => previous.filter((task) => task.id !== id));
    });
  };

  function submitPaste(event: FormEvent) {
    event.preventDefault();
    void inspectInput(paste);
  }

  async function begin() {
    if (!inspection || !chosen || starting) return;
    setStarting(true);
    setStartError(null);
    try {
      const task = await invoke<TransferTask>("download_start", {
        workId: inspection.workId,
        optionId: chosen,
      });
      setTasks((previous) => [...previous.filter((item) => item.id !== task.id), task]);
      setInspection(null);
      setPaste("");
      onOpenRef.current(true);
      try {
        await pull();
      } catch {
        // The returned task is already a truthful starting state; polling
        // will pick it up as soon as the manager answers.
      }
    } catch (error) {
      setStartError(errorText(error));
    } finally {
      setStarting(false);
    }
  }

  const ordered = [...tasks].reverse();
  const receiving = tasks.some((task) => task.status === "downloading");
  const stopping = tasks.some((task) => task.status === "pausing" || task.status === "cancelling");
  const waiting = tasks.some((task) => !isLive(task.status) && !(task.status === "done" && !task.error));
  const allFinished = tasks.length > 0 && tasks.every((task) => task.status === "done" && !task.error);
  return (
    <>
      <div className={`transfer-drop ${dragActive ? "is-active" : ""}`} aria-hidden={!dragActive}>
        <div className="transfer-drop-inner">
          <span className="transfer-drop-mark"><InboxIcon size={34} /></span>
          <p className="transfer-eyebrow">收件</p>
          <strong>{inspecting ? "正在看作品目录…" : "松手，收进幕间"}</strong>
          <span>asmr.one 的作品地址 · 选音质，匹配的字幕、插画和资料一起收</span>
        </div>
      </div>

      {inspection && (
        <div ref={dialogLayerRef} className="transfer-modal-layer" role="presentation" onMouseDown={(event) => { if (event.target === event.currentTarget && !starting) { setInspection(null); setStartError(null); } }}>
          <section ref={dialogRef} tabIndex={starting ? 0 : -1} aria-busy={starting} onKeyDown={dialogKeys} className="transfer-modal" role="dialog" aria-modal="true" aria-labelledby="transfer-dialog-title">
            <button type="button" className="transfer-modal-close" aria-label="关闭收件" disabled={starting} onClick={() => { if (!starting) { setInspection(null); setStartError(null); } }}><CloseIcon size={17} /></button>
            <p className="transfer-eyebrow">收件 · {inspection.workId}</p>
            <h2 id="transfer-dialog-title">这一部，选哪种音质？</h2>
            <p className="transfer-work-title">{inspection.title}</p>
            <p className="transfer-intro">
              {inspection.options.length > 1
                ? "只选一种音质，不会重复收其他格式。插画和文字资料随所选音频一起收；每首音频至多自动对应一份字幕，重复或没有对应的字幕不会硬配。"
                : "目录里只有这一种音质。确认后，所选音频会连同作品公开的插画、文字资料一起收进馆藏；每首音频至多自动对应一份字幕，重复或没有对应的字幕不会硬配。"}
            </p>
            {inspection.existingFolder && <p className="transfer-existing">馆藏里已经有这个编号的文件夹。这次会另起一个名字，不覆盖原来的。</p>}
            <div className={`transfer-options ${inspection.options.length === 1 ? "is-single" : ""}`} role="radiogroup" aria-label="选择要收的音频音质">
              {inspection.options.map((option, index) => (
                <button
                  type="button"
                  key={option.id}
                  role="radio"
                  aria-checked={chosen === option.id}
                  tabIndex={chosen === option.id ? 0 : -1}
                  className={`transfer-option ${chosen === option.id ? "is-chosen" : ""}`}
                  disabled={starting}
                  onClick={() => { setChosen(option.id); setStartError(null); }}
                  onKeyDown={(event) => optionKeys(event, index)}
                >
                  <span className="transfer-radio" aria-hidden="true"><i /></span>
                  <span className="transfer-option-copy">
                    <strong>{option.label}</strong>
                    <span>{option.format} · {option.fileCount} 首音频</span>
                    <span className="transfer-option-extras">{extrasText(option.extras)}</span>
                  </span>
                  <span className="transfer-option-size" title="所选音频与随附文件合计大小">{formatBytes(option.totalBytes + option.extras.totalBytes)}</span>
                  {index === 0 && <span className="transfer-option-tag">默认</span>}
                </button>
              ))}
            </div>
            <div className="transfer-guard">
              <span aria-hidden="true">同收附件</span>
              <p>只收所选音质，不重复下载其他格式。每首音频至多自动匹配一份公开字幕，全部公开插画和文字资料随件入馆；核对全部文件后才会出现在馆藏。</p>
            </div>
            {startError && <p className="transfer-start-error" role="alert">{startError}</p>}
            <div className="transfer-modal-actions">
              <button type="button" className="transfer-button quiet" disabled={starting} onClick={() => { setInspection(null); setStartError(null); }}>先不收</button>
              <button type="button" className="transfer-button primary begin" disabled={starting || !chosen} onClick={() => void begin()}>
                {starting ? "正在准备收件…" : "收进馆藏"}
                {!starting && <ArrowIcon size={16} />}
              </button>
            </div>
          </section>
        </div>
      )}

      {open && (
        <aside className="transfer-shelf" aria-label="收件台">
          <header className="transfer-shelf-head">
            <div>
              <p className="transfer-eyebrow">收件台</p>
              <h2>{receiving ? "正在替你收好" : stopping ? "正在把收件停下…" : allFinished ? "都替你收好了" : waiting ? "有收件等你处理" : ordered.length ? "等着你收的下一部" : "把作品地址拖进窗口"}</h2>
            </div>
            <button type="button" className="transfer-shelf-close" aria-label="收起收件台" title="收起，下载照常继续" onClick={() => onOpenChange(false)}><CloseIcon size={16} /></button>
          </header>

          <div className="transfer-shelf-scroll">
            {ordered.length === 0 ? (
              <div className="transfer-empty">
                <span className="transfer-empty-mark" aria-hidden="true"><InboxIcon size={28} /></span>
                <strong>拖作品页的地址，不是文件按钮本身。</strong>
                <p>浏览器里把 <code>asmr.one/work/RJ…</code> 的地址拖到幕间窗口，松手后选一种音质，字幕、插画和资料一起收。也可以直接把地址粘贴在下面。</p>
              </div>
            ) : (
              <div className="transfer-task-list">
                {ordered.map((task) => (
                  <TaskRow
                    key={task.id}
                    task={task}
                    pendingAction={pending[task.id] ?? null}
                    onPause={pause}
                    onResume={resume}
                    onCancel={cancel}
                    onDismiss={dismiss}
                    onLibrary={() => { onLibraryRef.current(); onOpenRef.current(false); }}
                  />
                ))}
              </div>
            )}

            <form className="transfer-paste" onSubmit={submitPaste}>
              <label htmlFor="transfer-paste-input">{ordered.length ? "再收一部" : "粘贴作品地址"}</label>
              <div className="transfer-paste-row">
                <input
                  id="transfer-paste-input"
                  value={paste}
                  onChange={(event) => setPaste(event.target.value)}
                  placeholder="asmr.one/work/RJ… 或 RJ 编号"
                  autoComplete="off"
                  spellCheck={false}
                  disabled={inspecting}
                />
                <button type="submit" disabled={inspecting || !paste.trim()} aria-label="查看这部作品的音质和随附文件">{inspecting ? "查看中…" : "查看目录"}</button>
              </div>
            </form>
            <p className="transfer-privacy">只读取 asmr.one 的公开目录，不读取浏览器登录状态。下载到当前聆听文件夹；速度取决于网络和对方服务器。</p>
          </div>
        </aside>
      )}
    </>
  );
}
