import { useEffect, useRef } from "react";
import { ReliefEngine } from "./reliefEngine";
import type { ReliefFit } from "./reliefMath";

/**
 * One interactive picture surface. The parent unmounts this component when
 * relief is switched off, when the artwork changes, or when loading fails;
 * the ordinary <img> remains the fallback in all three cases.
 */
export default function ReliefPicture({ url, title, fit, depth, onReady, onError }: {
  url: string;
  title: string;
  fit: ReliefFit;
  depth: number;
  onReady: () => void;
  onError: () => void;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const auraRef = useRef<HTMLDivElement>(null);
  const engineRef = useRef<ReliefEngine | null>(null);
  const callbacks = useRef({ onReady, onError });
  callbacks.current = { onReady, onError };

  useEffect(() => {
    const canvas = canvasRef.current;
    const aura = auraRef.current;
    if (!canvas || !aura) return;
    let disposed = false;
    let engine: ReliefEngine;
    try {
      engine = new ReliefEngine(canvas, aura, fit, depth);
    } catch {
      callbacks.current.onError();
      return;
    }
    engineRef.current = engine;
    void engine.load(url).then(() => {
      if (disposed || engineRef.current !== engine) return;
      callbacks.current.onReady();
    }).catch(() => {
      if (disposed || engineRef.current !== engine) return;
      engine.dispose();
      engineRef.current = null;
      callbacks.current.onError();
    });
    return () => {
      disposed = true;
      engine.dispose();
      if (engineRef.current === engine) engineRef.current = null;
    };
    // Depth is applied by the effect below. A changed depth while the first
    // picture is still computing is read from engine.depth when it draws.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [url, fit]);

  useEffect(() => {
    engineRef.current?.setDepth(depth);
  }, [depth, fit]);

  return (
    <>
      <canvas
        ref={canvasRef}
        className={`art-${fit === "cover" ? "wide" : "poster"} relief-canvas`}
        role="img"
        aria-label={`${title} 的插画 · 立体画片，移动鼠标会让光与近处表面跟随`}
        style={{ visibility: depth > 0 ? undefined : "hidden" }}
      />
      <div ref={auraRef} className={`relief-aura is-${fit}`} aria-hidden="true" />
    </>
  );
}
