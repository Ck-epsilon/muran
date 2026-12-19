import { check, type Update } from "@tauri-apps/plugin-updater";
import { useCallback, useEffect, useRef, useState, type SetStateAction } from "react";
import { CloseIcon, UpdateIcon, errorText } from "./ui";

export type UpdatePhase = "idle" | "checking" | "downloading" | "ready" | "installing" | "current" | "error";
export type UpdateFailure = "check" | "download" | "install" | null;

export type UpdateStatus = {
  phase: UpdatePhase;
  version: string | null;
  percent: number | null;
  visible: boolean;
  failure: UpdateFailure;
};

const INITIAL: UpdateStatus = { phase: "idle", version: null, percent: null, visible: false, failure: null };
export const UPDATE_CHECK_INTERVAL = 6 * 60 * 60 * 1000;

/** Unhandled update work: still arriving, or downloaded and waiting for the
 * person to choose when to restart. A dismissed banner does not clear this. */
export function updateNeedsAttention(status: Pick<UpdateStatus, "phase">) {
  return status.phase === "downloading" || status.phase === "ready";
}

export function useAppUpdater() {
  const [status, setStatusState] = useState<UpdateStatus>(INITIAL);
  const statusRef = useRef<UpdateStatus>(INITIAL);
  const updateRef = useRef<Update | null>(null);
  const checkingRef = useRef(false);
  const installingRef = useRef(false);
  const mountedRef = useRef(true);
  const lastCheckStartedRef = useRef(Date.now());

  const setStatus = useCallback((next: SetStateAction<UpdateStatus>) => {
    setStatusState((previous) => {
      const value = typeof next === "function" ? next(previous) : next;
      statusRef.current = value;
      return value;
    });
  }, []);

  const reveal = useCallback(() => {
    setStatus((previous) => (previous.visible ? previous : { ...previous, visible: true }));
  }, [setStatus]);

  const dismiss = useCallback(() => {
    setStatus((previous) => ({ ...previous, visible: false }));
  }, [setStatus]);

  const checkNow = useCallback(async (manual: boolean) => {
    const atStart = statusRef.current;
    if (atStart.phase === "installing") return;
    if (checkingRef.current || atStart.phase === "downloading" || atStart.phase === "ready") {
      if (manual) reveal();
      return;
    }

    lastCheckStartedRef.current = Date.now();
    checkingRef.current = true;
    setStatus((previous) => ({
      phase: "checking",
      version: null,
      percent: null,
      visible: manual ? true : previous.visible,
      failure: null,
    }));

    let next: Update | null;
    try {
      next = await check({ timeout: 30_000 });
    } catch (error) {
      checkingRef.current = false;
      console.warn("update check did not finish:", errorText(error));
      if (mountedRef.current) {
        setStatus((previous) => ({
          phase: "error",
          version: null,
          percent: null,
          visible: manual ? true : previous.visible,
          failure: "check",
        }));
      }
      return;
    }

    if (!mountedRef.current) {
      checkingRef.current = false;
      if (next) void next.close().catch(() => {});
      return;
    }
    if (!next) {
      checkingRef.current = false;
      setStatus({ phase: "current", version: null, percent: null, visible: manual, failure: null });
      return;
    }

    const pending = next;
    updateRef.current = pending;
    setStatus({ phase: "downloading", version: pending.version, percent: null, visible: true, failure: null });

    let received = 0;
    let total: number | undefined;
    let shownPercent: number | null = null;
    try {
      await pending.download((event) => {
        if (!mountedRef.current) return;
        if (event.event === "Started") {
          total = event.data.contentLength;
        } else if (event.event === "Progress") {
          received += event.data.chunkLength;
          const percent = total && total > 0 ? Math.min(100, Math.floor((received / total) * 100)) : null;
          if (percent !== shownPercent) {
            shownPercent = percent;
            setStatus((previous) => previous.phase === "downloading" && previous.version === pending.version
              ? { ...previous, percent }
              : previous);
          }
        }
      });
      if (!mountedRef.current) return;
      // The updater downloads into memory, checks the signed version against the
      // embedded public key, and only then resolves. Installing waits for the
      // listener's explicit restart so playback is never interrupted.
      setStatus((previous) => previous.version === pending.version
        ? { ...previous, phase: "ready", percent: 100 }
        : previous);
    } catch (error) {
      console.warn("update download did not finish:", errorText(error));
      if (updateRef.current === pending) updateRef.current = null;
      void pending.close().catch(() => {});
      if (mountedRef.current) {
        setStatus((previous) => ({
          phase: "error",
          version: pending.version,
          percent: null,
          visible: previous.visible,
          failure: "download",
        }));
      }
    } finally {
      checkingRef.current = false;
    }
  }, [reveal, setStatus]);

  const installNow = useCallback(async () => {
    const pending = updateRef.current;
    if (!pending || installingRef.current || statusRef.current.phase !== "ready") return;
    installingRef.current = true;
    setStatus((previous) => ({ ...previous, phase: "installing", visible: true, failure: null }));
    try {
      // On Windows this launches the verified NSIS installer, exits this
      // process, and asks the installer to reopen the updated app.
      await pending.install({ restartAfterInstall: true });
      if (mountedRef.current) {
        updateRef.current = null;
        void pending.close().catch(() => {});
        setStatus({ phase: "error", version: pending.version, percent: 100, visible: true, failure: "install" });
      }
    } catch (error) {
      console.warn("update installer did not start:", errorText(error));
      if (mountedRef.current) {
        updateRef.current = null;
        void pending.close().catch(() => {});
        setStatus({ phase: "error", version: pending.version, percent: 100, visible: true, failure: "install" });
      }
    } finally {
      installingRef.current = false;
    }
  }, [setStatus]);

  const activate = useCallback(() => {
    const phase = statusRef.current.phase;
    if (phase === "ready" || phase === "downloading") {
      reveal();
    } else if (phase !== "installing") {
      void checkNow(true);
    }
  }, [checkNow, installNow, reveal]);

  const retry = useCallback(() => { void checkNow(true); }, [checkNow]);

  useEffect(() => {
    mountedRef.current = true;
    const firstCheck = window.setTimeout(() => { void checkNow(false); }, 1_800);
    const periodicCheck = window.setInterval(() => { void checkNow(false); }, UPDATE_CHECK_INTERVAL);
    // A sleeping laptop, minimized webview or throttled background timer can
    // delay setInterval. Keep the six-hour cadence, but catch up when the
    // window is next visible/focused if that cadence is already due.
    const checkIfDue = () => {
      if (document.visibilityState !== "visible") return;
      if (Date.now() - lastCheckStartedRef.current < UPDATE_CHECK_INTERVAL) return;
      void checkNow(false);
    };
    window.addEventListener("focus", checkIfDue);
    window.addEventListener("online", checkIfDue);
    document.addEventListener("visibilitychange", checkIfDue);
    return () => {
      mountedRef.current = false;
      window.clearTimeout(firstCheck);
      window.clearInterval(periodicCheck);
      window.removeEventListener("focus", checkIfDue);
      window.removeEventListener("online", checkIfDue);
      document.removeEventListener("visibilitychange", checkIfDue);
      const pending = updateRef.current;
      updateRef.current = null;
      if (pending) void pending.close().catch(() => {});
    };
  }, [checkNow]);

  useEffect(() => {
    if (!status.visible || status.phase !== "current") return;
    const timeout = window.setTimeout(() => {
      setStatus((previous) => previous.phase === "current" ? { ...previous, visible: false } : previous);
    }, 4_800);
    return () => window.clearTimeout(timeout);
  }, [setStatus, status.phase, status.visible]);

  return { status, activate, installNow, retry, dismiss };
}

export function updateActionLabel(status: UpdateStatus) {
  switch (status.phase) {
    case "checking": return "正在检查更新…";
    case "downloading": return `正在下载新版本 ${status.version}${status.percent === null ? "" : ` · ${status.percent}%`} · 点击查看`;
    case "ready": return `新版本 ${status.version} 已备好 · 点击查看`;
    case "installing": return `正在安装新版本 ${status.version}…`;
    case "current": return "已是最新版本 · 点击再次检查";
    case "error": return "上次更新未完成 · 点击重试";
    default: return "检查更新";
  }
}

export function UpdateBanner({ status, onInstall, onRetry, onDismiss }: {
  status: UpdateStatus;
  onInstall: () => void;
  onRetry: () => void;
  onDismiss: () => void;
}) {
  if (!status.visible || status.phase === "idle") return null;
  const busy = status.phase === "checking" || status.phase === "downloading" || status.phase === "installing";
  const failed = status.phase === "error";

  return (
    <div className="update-banner" role="status" aria-live="polite" data-update-phase={status.phase} data-update-failure={status.failure ?? undefined}>
      <span className={`update-banner-mark ${busy ? "is-busy" : ""} ${status.phase === "ready" ? "is-ready" : ""}`} aria-hidden="true">
        <UpdateIcon size={17} />
      </span>
      <div className="update-banner-copy">
        {status.phase === "checking" && <strong>正在检查新版本…</strong>}
        {status.phase === "downloading" && (
          <>
            <strong>正在下载新版本 {status.version}</strong>
            <span className={`update-progress ${status.percent === null ? "is-indeterminate" : ""}`} role="progressbar" aria-label="更新下载进度" aria-valuemin={0} aria-valuemax={100} aria-valuenow={status.percent ?? undefined}><i style={{ width: `${status.percent ?? 26}%` }} /></span>
            <span className="update-percent">{status.percent === null ? "…" : `${status.percent}%`}</span>
          </>
        )}
        {status.phase === "ready" && <strong>新版本 {status.version} 已备好</strong>}
        {status.phase === "installing" && <strong>正在安装新版本 {status.version}，幕间会自动重新打开。</strong>}
        {status.phase === "current" && <strong>已是最新版本</strong>}
        {failed && status.failure === "check" && <><strong>暂时无法检查更新</strong><span>网络不可用不影响聆听。</span></>}
        {failed && status.failure === "download" && <><strong>新版本 {status.version} 下载未完成</strong><span>当前版本不受影响，稍后再试。</span></>}
        {failed && status.failure === "install" && <><strong>新版本没有安装成功</strong><span>当前版本仍然保留，请稍后再试。</span></>}
      </div>
      {status.phase === "ready" && (
        <div className="update-banner-actions">
          <button className="update-primary" onClick={onInstall}>重启更新</button>
          <button className="update-later" onClick={onDismiss}>稍后</button>
        </div>
      )}
      {failed && <button className="update-primary" onClick={onRetry}>重试</button>}
      {status.phase !== "ready" && status.phase !== "installing" && !failed && (
        <button className="update-dismiss" onClick={onDismiss} aria-label="收起更新提示" title="收起"><CloseIcon size={14} /></button>
      )}
      {failed && <button className="update-dismiss" onClick={onDismiss} aria-label="关闭更新提示" title="关闭"><CloseIcon size={14} /></button>}
    </div>
  );
}
