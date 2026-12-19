import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import type { Playback, Snapshot } from "./types";

export default function Floating() {
  const [playback, setPlayback] = useState<Playback | null>(null);
  const captionRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    (async () => {
      try {
        unlisten = await listen<Playback>("playback", (event) => {
          if (!disposed) setPlayback(event.payload);
        });
        const snapshot = await invoke<Snapshot>("bootstrap");
        if (!disposed) setPlayback(snapshot.playback);
      } catch (error) {
        console.error(error);
      }
    })();
    return () => { disposed = true; unlisten?.(); };
  }, []);

  const lines = playback?.error ? ["这一幕暂时没有声音"] : playback?.caption?.lines ?? [];
  const captionKey = lines.join("\n");
  const startDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    void getCurrentWindow().startDragging().catch((error) => console.error(error));
  };
  // The native overlay is much larger than its text. Report the actual line
  // boxes (plus room for the soft shadow), so Windows ignores the pointer on
  // all transparent margins and allows clicks to reach the app underneath.
  useLayoutEffect(() => {
    let cancelled = false;
    const report = () => {
      if (cancelled) return;
      const caption = captionRef.current;
      const bounds = playback?.floating && caption
        ? Array.from(caption.querySelectorAll("p"), (line) => {
            const rect = line.getBoundingClientRect();
            const room = 40;
            return [rect.left - room, rect.top - room, rect.right + room, rect.bottom + room];
          })
        : null;
      void invoke("set_floating_hit_area", { bounds }).catch((error) => console.error("floating hit area", error));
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
  }, [captionKey, playback?.floating]);
  return (
    <div className="floating-root">
      {lines.length > 0 && (
        <div ref={captionRef} className="floating-caption" onPointerDown={startDrag} aria-live={playback?.playing ? "off" : "polite"} aria-atomic="true">
          {lines.map((line, index) => <p key={`${playback?.caption?.startMs}-${index}`}>{line}</p>)}
        </div>
      )}
    </div>
  );
}
