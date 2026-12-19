import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { CloseIcon, HeadphonesIcon, SillIcon, errorText } from "./ui";

export type CloseChoice = "sill" | "tray" | "exit";

export default function CloseDialog({
  onChoose,
  onCancel,
}: {
  onChoose: (choice: CloseChoice) => Promise<void>;
  onCancel: () => void;
}) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const [busy, setBusy] = useState<CloseChoice | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    cancelRef.current?.focus();
  }, []);

  const cancel = () => {
    if (!busy) onCancel();
  };

  const choose = async (choice: CloseChoice) => {
    if (busy) return;
    setBusy(choice);
    setProblem(null);
    try {
      await onChoose(choice);
    } catch (error) {
      setProblem(errorText(error));
      setBusy(null);
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      cancel();
      return;
    }
    if (event.key !== "Tab") return;
    const focusable = Array.from(
      dialogRef.current?.querySelectorAll<HTMLElement>("button:not([disabled])") ?? [],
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
    <div className="close-layer" role="presentation">
      <div className="close-backdrop" aria-hidden="true" onPointerDown={cancel} />
      <div
        className="close-dialog"
        ref={dialogRef}
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="close-title"
        aria-describedby="close-description"
        onKeyDown={onKeyDown}
      >
        <button type="button" className="close-x" onClick={cancel} disabled={Boolean(busy)} aria-label="取消关闭">
          <CloseIcon size={18} />
        </button>
        <p className="close-kicker">幕间 · 先把声音留住</p>
        <h2 id="close-title">要怎样收起幕间？</h2>
        <p id="close-description" className="close-description">
          你还在听。前两种只是把窗口收起来，当前曲目、位置和循环都会继续。
        </p>
        <div className="close-choices">
          <button type="button" className="close-choice sill-choice" onClick={() => void choose("sill")} disabled={Boolean(busy)}>
            <span className="close-choice-icon"><SillIcon size={25} /></span>
            <span className="close-choice-copy">
              <span><strong>窗台模式</strong><i>推荐 · 留一扇小窗</i></span>
              <small>主窗收起，桌面右下角留下一张置顶小画窗：插画、字幕与进度一直在。鼠标移上去，才浮出播放、上一句、下一句和返回主窗。</small>
            </span>
            <span className="close-choice-arrow" aria-hidden="true">→</span>
          </button>
          <button type="button" className="close-choice tray-choice" onClick={() => void choose("tray")} disabled={Boolean(busy)}>
            <span className="close-choice-icon"><HeadphonesIcon size={24} /></span>
            <span className="close-choice-copy">
              <span><strong>最小化到托盘</strong><i>安静地听</i></span>
              <small>从任务栏收起，声音继续。单击系统托盘里的幕间，随时回到主窗。</small>
            </span>
            <span className="close-choice-arrow" aria-hidden="true">→</span>
          </button>
          <button type="button" className="close-choice exit-choice" onClick={() => void choose("exit")} disabled={Boolean(busy)}>
            <span className="close-choice-icon"><CloseIcon size={22} /></span>
            <span className="close-choice-copy">
              <span><strong>彻底关闭幕间</strong><i>结束这段聆听</i></span>
              <small>停止播放并退出应用。最后的播放位置和聆听时间会先保存。</small>
            </span>
            <span className="close-choice-arrow" aria-hidden="true">→</span>
          </button>
        </div>
        {problem && <p className="close-problem" role="alert">{problem} 没有退出，声音保持原样。</p>}
        <div className="close-foot">
          <span>{busy === "exit" ? "正在安放最后的位置并退出…" : busy ? "正在收起窗口…" : "也可以先不关闭，继续听下去。"}</span>
          <button ref={cancelRef} type="button" className="quiet-button" onClick={cancel} disabled={Boolean(busy)}>取消，继续聆听</button>
        </div>
      </div>
    </div>
  );
}
