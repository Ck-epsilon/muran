import {
  auraRadiusForPaintedWidth,
  clampReliefDepth,
  criticallyDampedStep,
  lampFromPointer,
  localLightWeight,
  normalizeDirection,
  paintedRectFor,
  PULL_DEPTH,
  PULL_RADIUS_FRACTION,
  reliefPointFromPointer,
  reliefSizeFor,
  viewportPointFor,
  writePremultipliedRgbaSample,
  type ReliefFit,
} from "./reliefMath";

/*
 * Screen-space artwork relief.
 *
 * The picture itself is the only input: luminance becomes a height field,
 * three sliding box passes approximate a Gaussian, and its gradient bends a
 * per-pixel normal. A virtual lamp then re-lights those normals in linear
 * light. A small radial resampling bends the result inward around the
 * pointer. No pixel leaves this window and there is no model or asset upload.
 *
 * The constants below are the prototype values at its 960x720 working size.
 * SIGMA_AT_1600 and DEFAULT_STRENGTH scale with the working resolution.
 */

const GAMMA = 0.65;
const SIGMA_AT_1600 = 17;
const DEFAULT_STRENGTH = 185;
const SLOPE_CAP = 2.4;
const GAIN = 0.94;
const FLOOR = 0.34;
const DEFAULT_DEPTH = 65;
const PULL_RADIUS = PULL_RADIUS_FRACTION;
const LUT_SIZE = 4096;
const LUT_LAST = LUT_SIZE - 1;
const DEFAULT_LAMP = Float32Array.from(normalizeDirection(-0.43, -0.61, 0.665));
// The picture keeps one fixed base light. A pointer only mixes part of a
// second light into the small pool where its lens and aura already live.
// Leaving the rest of the picture on the same illumination avoids the whole
// artwork's highlights and shadows sweeping whenever the hand moves.
const POINTER_LIGHT_MIX = 0.62;
const LIGHT_SMOOTH_TIME = 0.12;
const MOTION_EPSILON = 0.0005;
const MOTION_VELOCITY_EPSILON = 0.001;
const POSITION_EPSILON = 0.02;
const MAX_FRAME_SECONDS = 0.05;
const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

export type ReliefDiagnostics = {
  phase: "ready";
  resolution: [number, number];
  sourceResolution: [number, number];
  fit: ReliefFit;
  depth: number;
  cpuMs: number;
  frames: number;
  reliefFrames: number;
  lastDrawMs: number;
  drawMsTotal: number;
  drawMsMean: number;
  lamp: [number, number, number];
  defaultLamp: [number, number, number];
  normalsReady: boolean;
  gravity: {
    strength: number;
    targetPull: number;
    position: [number, number];
    radius: number;
    depth: number;
    lastWarpPull: number;
    edgeClampsLastFrame: number;
  };
  auraActive: boolean;
  auraRadius: number;
  auraX: number;
  auraY: number;
  reducedMotion: boolean;
};

declare global {
  interface Window {
    __MURAN_RELIEF__?: () => ReliefDiagnostics;
  }
}

function srgbToLinear(v: number): number {
  return v <= 0.04045 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4);
}

function boxesForGauss(sigma: number, count: number): number[] {
  const wIdeal = Math.sqrt((12 * sigma * sigma) / count + 1);
  let wl = Math.floor(wIdeal);
  if ((wl & 1) === 0) wl -= 1;
  const wu = wl + 2;
  const m = Math.round((12 * sigma * sigma - count * wl * wl - 4 * count * wl - 3 * count) / (-4 * wl - 4));
  const widths = new Array<number>(count).fill(wu);
  for (let i = 0; i < m; i++) widths[i] = wl;
  return widths;
}

function boxH(src: Float32Array, dst: Float32Array, width: number, height: number, r: number): void {
  const inv = 1 / (2 * r + 1);
  const last = width - 1;
  for (let y = 0; y < height; y++) {
    const off = y * width;
    let sum = 0;
    for (let k = -r; k <= r; k++) sum += src[off + Math.min(last, Math.max(0, k))];
    for (let x = 0; x < width; x++) {
      dst[off + x] = sum * inv;
      const add = Math.min(last, Math.max(0, x + r + 1));
      const remove = Math.min(last, Math.max(0, x - r));
      sum += src[off + add] - src[off + remove];
    }
  }
}

function boxV(src: Float32Array, dst: Float32Array, width: number, height: number, r: number): void {
  const inv = 1 / (2 * r + 1);
  const last = height - 1;
  for (let x = 0; x < width; x++) {
    let sum = 0;
    for (let k = -r; k <= r; k++) sum += src[Math.min(last, Math.max(0, k)) * width + x];
    for (let y = 0; y < height; y++) {
      const i = y * width + x;
      dst[i] = sum * inv;
      const add = Math.min(last, Math.max(0, y + r + 1));
      const remove = Math.min(last, Math.max(0, y - r));
      sum += src[add * width + x] - src[remove * width + x];
    }
  }
}

function gaussianBlur(input: Float32Array, sigma: number, count: number, width: number, height: number): Float32Array {
  const work = Float32Array.from(input);
  const tmp = new Float32Array(input.length);
  for (const boxWidth of boxesForGauss(sigma, count)) {
    const r = (boxWidth - 1) >> 1;
    boxH(work, tmp, width, height, r);
    boxV(tmp, work, width, height, r);
  }
  return work;
}

export class ReliefEngine {
  private readonly canvas: HTMLCanvasElement;
  private readonly aura: HTMLElement;
  private readonly fit: ReliefFit;
  private readonly reducedMotion = window.matchMedia(REDUCED_MOTION_QUERY);
  private readonly ctx: CanvasRenderingContext2D;

  private W = 0;
  private H = 0;
  private N = 0;
  private sourceWidth = 0;
  private sourceHeight = 0;
  private depth: number;
  private ready = false;
  private destroyed = false;
  private cpuMs = 0;

  private frames = 0;
  private reliefFrames = 0;
  private drawMsTotal = 0;
  private lastDrawMs = 0;

  private readonly lamp = Float32Array.from(DEFAULT_LAMP);
  private readonly targetLamp = Float32Array.from(DEFAULT_LAMP);
  private readonly lampVelocity = new Float32Array(3);
  private gravityX = 0;
  private gravityY = 0;
  private targetGravityX = 0;
  private targetGravityY = 0;
  private gravityVelocityX = 0;
  private gravityVelocityY = 0;
  private gravityStrength = 0;
  private gravityStrengthVelocity = 0;
  private targetPull = 0;
  private lastWarpPull = 0;
  private lastWarpEdgeClamps = 0;
  private lastMotionAt = 0;
  private pendingFrame = 0;
  private pendingAuraFrame = 0;
  private auraRadius = 100;
  private auraX = 0;
  private auraY = 0;

  private originalImage: ImageData | null = null;
  private tangents: Float32Array | null = null;
  private sourceLinear: Float32Array | null = null;
  private normalsX: Float32Array | null = null;
  private normalsY: Float32Array | null = null;
  private normalsZ: Float32Array | null = null;
  private baseShades: Float32Array | null = null;
  private baseLit: ImageData | null = null;
  private litImage: ImageData | null = null;
  private output: ImageData | null = null;
  private gammaLut: Uint8Array | null = null;
  private resizeObserver: ResizeObserver | null = null;

  constructor(canvas: HTMLCanvasElement, aura: HTMLElement, fit: ReliefFit, depth: number) {
    this.canvas = canvas;
    this.aura = aura;
    this.fit = fit;
    this.depth = clampReliefDepth(depth);
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    if (!ctx) throw new Error("Canvas 2D unavailable");
    this.ctx = ctx;

    canvas.addEventListener("pointerdown", this.onPointer);
    canvas.addEventListener("animationend", this.onAnimationEnd);
    // Track on the window so passing over overlaid captions is a continuous
    // move over the same artwork, not a pointerleave followed by a new entry.
    // onPointer still admits only artwork pixels and the caption itself.
    window.addEventListener("pointermove", this.onPointer, { passive: true });
    window.addEventListener("pointerup", this.onPointerEnd);
    window.addEventListener("pointercancel", this.onPointerEnd);
    window.addEventListener("pointerout", this.onWindowPointerOut);
    window.addEventListener("blur", this.onWindowBlur);
    window.addEventListener("resize", this.onAnimationEnd, { passive: true });
    this.reducedMotion.addEventListener("change", this.onReducedMotionChange);
  }

  async load(url: string): Promise<void> {
    const started = performance.now();
    const src = new Image();
    src.decoding = "async";
    // Tauri's local asset protocol, like any http asset, is cross-origin to
    // the webview. Without this the canvas could display but never be read.
    src.crossOrigin = "anonymous";
    src.src = url;
    await src.decode();
    if (this.destroyed) return;

    this.sourceWidth = src.naturalWidth;
    this.sourceHeight = src.naturalHeight;
    const { width: W, height: H } = reliefSizeFor(this.sourceWidth, this.sourceHeight);
    const N = W * H;
    this.W = W;
    this.H = H;
    this.N = N;
    this.gravityX = this.targetGravityX = W / 2;
    this.gravityY = this.targetGravityY = H / 2;
    // Chromium does not crop a canvas bitmap with CSS object-fit. Size a
    // cover canvas to the same aspect as its buffer and let the room clip the
    // overflow, so the painted surface is neither stretched nor squashed.
    this.layoutCanvas();

    // Changing the backing size also clears the canvas and its context state.
    this.canvas.width = W;
    this.canvas.height = H;
    this.ctx.imageSmoothingEnabled = true;
    this.ctx.imageSmoothingQuality = "high";
    this.ctx.clearRect(0, 0, W, H);
    this.ctx.drawImage(src, 0, 0, W, H);
    const originalImage = this.ctx.getImageData(0, 0, W, H);
    this.originalImage = originalImage;

    const raw = originalImage.data;
    const height = new Float32Array(N);
    const sourceLinear = new Float32Array(N * 3);
    for (let i = 0, j = 0, k = 0; i < N; i++, j += 4, k += 3) {
      const r = srgbToLinear(raw[j] / 255);
      const g = srgbToLinear(raw[j + 1] / 255);
      const b = srgbToLinear(raw[j + 2] / 255);
      sourceLinear[k] = r;
      sourceLinear[k + 1] = g;
      sourceLinear[k + 2] = b;
      const luminance = (raw[j] * 0.2126 + raw[j + 1] * 0.7152 + raw[j + 2] * 0.0722) / 255;
      // Transparent pixels should not push the surface around. Fading the
      // height with alpha also keeps cut-out edges quiet.
      height[i] = Math.pow(Math.max(0, luminance), GAMMA) * (raw[j + 3] / 255);
    }
    this.sourceLinear = sourceLinear;

    // Scale relative to the longest working edge. At the prototype's 960 px
    // wide buffer this is exactly its 960 / 1600 factor; tall and square
    // pictures keep the same surface character instead of flattening out.
    const workScale = Math.max(W, H) / 1600;
    const soft = gaussianBlur(height, SIGMA_AT_1600 * workScale, 3, W, H);
    const tangents = new Float32Array(N * 2);
    const strengthScale = DEFAULT_STRENGTH * workScale;
    for (let y = 0; y < H; y++) {
      for (let x = 0; x < W; x++) {
        const i = y * W + x;
        const left = x > 0 ? i - 1 : i;
        const right = x < W - 1 ? i + 1 : i;
        const up = y > 0 ? i - W : i;
        const down = y < H - 1 ? i + W : i;
        tangents[i] = -(soft[right] - soft[left]) * (x > 0 && x < W - 1 ? 0.5 : 1) * strengthScale;
        tangents[i + N] = -(soft[down] - soft[up]) * (y > 0 && y < H - 1 ? 0.5 : 1) * strengthScale;
      }
    }
    this.tangents = tangents;

    const gammaLut = new Uint8Array(LUT_SIZE);
    for (let i = 0; i < LUT_SIZE; i++) {
      const v = i / LUT_LAST;
      const s = v <= 0.0031308 ? v * 12.92 : 1.055 * Math.pow(v, 1 / 2.4) - 0.055;
      gammaLut[i] = Math.round(s * 255);
    }
    this.gammaLut = gammaLut;
    this.litImage = this.ctx.createImageData(W, H);
    this.output = this.ctx.createImageData(W, H);

    this.buildNormals(this.depth / DEFAULT_DEPTH);
    this.draw();
    if (this.destroyed) return;
    this.cpuMs = performance.now() - started;
    this.ready = true;
    this.updateAuraBox();
    this.installDiagnostics();
    this.resizeObserver = new ResizeObserver(this.onContainerResize);
    this.resizeObserver.observe(this.canvas.parentElement ?? this.canvas);
    // Settle the hidden halo before the first pointer arrives (see
    // scheduleAuraSync for why this cannot use the immediate rect).
    this.scheduleAuraSync();
  }

  setDepth(next: number): void {
    const depth = clampReliefDepth(next);
    if (depth === this.depth) return;
    this.depth = depth;
    if (!this.ready || this.destroyed) return;
    if (depth <= 0) {
      this.settleAtRest();
      this.lastWarpPull = 0;
    } else {
      this.buildNormals(depth / DEFAULT_DEPTH);
    }
    this.schedule();
  }

  dispose(): void {
    if (this.destroyed) return;
    this.destroyed = true;
    if (this.pendingFrame) cancelAnimationFrame(this.pendingFrame);
    this.pendingFrame = 0;
    if (this.pendingAuraFrame) cancelAnimationFrame(this.pendingAuraFrame);
    this.pendingAuraFrame = 0;
    this.resizeObserver?.disconnect();
    this.resizeObserver = null;
    this.canvas.removeEventListener("pointerdown", this.onPointer);
    this.canvas.removeEventListener("animationend", this.onAnimationEnd);
    window.removeEventListener("pointermove", this.onPointer);
    window.removeEventListener("pointerup", this.onPointerEnd);
    window.removeEventListener("pointercancel", this.onPointerEnd);
    window.removeEventListener("pointerout", this.onWindowPointerOut);
    window.removeEventListener("blur", this.onWindowBlur);
    window.removeEventListener("resize", this.onAnimationEnd);
    this.reducedMotion.removeEventListener("change", this.onReducedMotionChange);
    this.canvas.classList.remove("is-awake");
    if (window.__MURAN_RELIEF__ === this.diagnostics) delete window.__MURAN_RELIEF__;
  }

  private readonly diagnostics = (): ReliefDiagnostics => ({
    phase: "ready",
    resolution: [this.W, this.H],
    sourceResolution: [this.sourceWidth, this.sourceHeight],
    fit: this.fit,
    depth: this.depth,
    cpuMs: this.cpuMs,
    frames: this.frames,
    reliefFrames: this.reliefFrames,
    lastDrawMs: this.lastDrawMs,
    drawMsTotal: this.drawMsTotal,
    drawMsMean: this.frames ? this.drawMsTotal / this.frames : 0,
    lamp: [this.lamp[0], this.lamp[1], this.lamp[2]],
    defaultLamp: [DEFAULT_LAMP[0], DEFAULT_LAMP[1], DEFAULT_LAMP[2]],
    normalsReady: Boolean(this.normalsX && this.normalsY && this.normalsZ),
    gravity: {
      strength: this.gravityStrength,
      targetPull: this.targetPull,
      position: [this.gravityX, this.gravityY],
      radius: this.W * PULL_RADIUS,
      depth: PULL_DEPTH,
      lastWarpPull: this.lastWarpPull,
      edgeClampsLastFrame: this.lastWarpEdgeClamps,
    },
    auraActive: this.canvas.classList.contains("is-awake"),
    auraRadius: this.auraRadius,
    auraX: this.auraX,
    auraY: this.auraY,
    reducedMotion: this.reducedMotion.matches,
  });

  private installDiagnostics(): void {
    // Read-only, local and tiny: the same state the prototype exposed, now on
    // the real component. It is replaced/removed together with this engine.
    window.__MURAN_RELIEF__ = this.diagnostics;
  }

  private buildNormals(factor: number): void {
    const N = this.N;
    const tangents = this.tangents;
    if (!tangents) return;
    const nx = new Float32Array(N);
    const ny = new Float32Array(N);
    const nz = new Float32Array(N);
    for (let i = 0; i < N; i++) {
      let sx = tangents[i] * factor;
      let sy = tangents[i + N] * factor;
      const cap = SLOPE_CAP / Math.max(1e-9, Math.hypot(sx, sy));
      if (cap < 1) {
        sx *= cap;
        sy *= cap;
      }
      const inv = 1 / Math.sqrt(sx * sx + sy * sy + 1);
      nx[i] = sx * inv;
      ny[i] = sy * inv;
      nz[i] = inv;
    }
    this.normalsX = nx;
    this.normalsY = ny;
    this.normalsZ = nz;
    this.buildBaseLight(nx, ny, nz);
  }

  /**
   * Cache the ordinary illumination. It is the resting appearance and the
   * stable background every pointer frame starts from. Only the small,
   * feathered pointer pool is then rewritten with the secondary light.
   */
  private buildBaseLight(nx: Float32Array, ny: Float32Array, nz: Float32Array): void {
    const lin = this.sourceLinear;
    const raw = this.originalImage?.data;
    const lut = this.gammaLut;
    if (!lin || !raw || !lut) return;
    const N = this.N;
    const shades = new Float32Array(N);
    const base = this.ctx.createImageData(this.W, this.H);
    const bytes = base.data;
    const lx = DEFAULT_LAMP[0];
    const ly = DEFAULT_LAMP[1];
    const lz = DEFAULT_LAMP[2];
    const invLz = 1 / lz;
    for (let i = 0, j = 0, k = 0; i < N; i++, j += 3, k += 4) {
      const ndl = nx[i] * lx + ny[i] * ly + nz[i] * lz;
      let sh = ndl > 0 ? 1 + GAIN * (ndl * invLz - 1) : 1 - GAIN;
      if (sh < FLOOR) sh = FLOOR;
      shades[i] = sh;
      let r = (lin[j] * sh * LUT_LAST + 0.5) | 0;
      let g = (lin[j + 1] * sh * LUT_LAST + 0.5) | 0;
      let b = (lin[j + 2] * sh * LUT_LAST + 0.5) | 0;
      if (r > LUT_LAST) r = LUT_LAST;
      if (g > LUT_LAST) g = LUT_LAST;
      if (b > LUT_LAST) b = LUT_LAST;
      bytes[k] = lut[r];
      bytes[k + 1] = lut[g];
      bytes[k + 2] = lut[b];
      bytes[k + 3] = raw[k + 3];
    }
    this.baseShades = shades;
    this.baseLit = base;
  }

  private draw(): void {
    const ctx = this.ctx;
    const original = this.originalImage;
    if (!original) return;
    if (this.depth <= 0) {
      this.lastWarpPull = 0;
      this.lastWarpEdgeClamps = 0;
      ctx.putImageData(original, 0, 0);
      this.frames += 1;
      return;
    }

    const lit = this.litImage;
    const output = this.output;
    const lut = this.gammaLut;
    const lin = this.sourceLinear;
    const nx = this.normalsX;
    const ny = this.normalsY;
    const nz = this.normalsZ;
    const base = this.baseLit;
    const baseShades = this.baseShades;
    if (!lit || !output || !lut || !lin || !nx || !ny || !nz || !base || !baseShades) return;
    const W = this.W;
    const H = this.H;
    const N = this.N;
    const d = lit.data;
    const raw = original.data;
    const t0 = performance.now();
    const pull = this.gravityStrength * Math.min(1, this.depth / DEFAULT_DEPTH);
    // Every frame starts with the same picture-wide illumination. This also
    // erases last frame's local pool as it moves; no old highlight lingers.
    d.set(base.data);
    const poolStrength = pull * POINTER_LIGHT_MIX;
    const poolRadius = W * PULL_RADIUS;
    const r2max = poolRadius * poolRadius;
    if (poolStrength > MOTION_EPSILON) {
      const cx = this.gravityX;
      const cy = this.gravityY;
      const left = Math.max(0, Math.floor(cx - poolRadius));
      const right = Math.min(W - 1, Math.ceil(cx + poolRadius));
      const top = Math.max(0, Math.floor(cy - poolRadius));
      const bottom = Math.min(H - 1, Math.ceil(cy + poolRadius));
      const lx = this.lamp[0];
      const ly = this.lamp[1];
      const lz = this.lamp[2];
      const invLz = 1 / lz;
      for (let y = top; y <= bottom; y++) {
        const dy = y - cy;
        for (let x = left; x <= right; x++) {
          const dx = x - cx;
          const weight = localLightWeight(dx * dx + dy * dy, r2max, poolStrength);
          if (weight <= 0) continue;
          const i = y * W + x;
          const ndl = nx[i] * lx + ny[i] * ly + nz[i] * lz;
          let pointerShade = ndl > 0 ? 1 + GAIN * (ndl * invLz - 1) : 1 - GAIN;
          if (pointerShade < FLOOR) pointerShade = FLOOR;
          const sh = baseShades[i] + (pointerShade - baseShades[i]) * weight;
          const j = i * 3;
          const k = i << 2;
          let r = (lin[j] * sh * LUT_LAST + 0.5) | 0;
          let g = (lin[j + 1] * sh * LUT_LAST + 0.5) | 0;
          let b = (lin[j + 2] * sh * LUT_LAST + 0.5) | 0;
          if (r > LUT_LAST) r = LUT_LAST;
          if (g > LUT_LAST) g = LUT_LAST;
          if (b > LUT_LAST) b = LUT_LAST;
          d[k] = lut[r];
          d[k + 1] = lut[g];
          d[k + 2] = lut[b];
          // Transparent artwork keeps its original alpha over the dark room.
          d[k + 3] = raw[k + 3];
        }
      }
    }
    this.lastWarpPull = pull < 0.0005 ? 0 : pull;
    if (pull < 0.0005) {
      this.lastWarpEdgeClamps = 0;
      ctx.putImageData(lit, 0, 0);
    } else {
      const src = d;
      const dst = output.data;
      const invR2 = 1 / r2max;
      const cx = this.gravityX;
      const cy = this.gravityY;
      const W4 = W << 2;
      const maxX = W - 1.0001;
      const maxY = H - 1.0001;
      let k = 0;
      let edgeClamps = 0;
      for (let y = 0; y < H; y++) {
        const dy = y - cy;
        for (let x = 0; x < W; x++, k += 4) {
          const dx = x - cx;
          const r2 = dx * dx + dy * dy;
          if (r2 >= r2max) {
            dst[k] = src[k];
            dst[k + 1] = src[k + 1];
            dst[k + 2] = src[k + 2];
            dst[k + 3] = src[k + 3];
            continue;
          }
          const falloff = 1 - r2 * invR2;
          const bend = PULL_DEPTH * pull * falloff * falloff;
          let sx = x + dx * bend;
          let sy = y + dy * bend;
          // Clamp both sides. Near an edge the outward sample can cross either
          // boundary; it must never wrap or read a negative texel.
          if (sx < 0) {
            sx = 0;
            edgeClamps += 1;
          } else if (sx > maxX) {
            sx = maxX;
            edgeClamps += 1;
          }
          if (sy < 0) {
            sy = 0;
            edgeClamps += 1;
          } else if (sy > maxY) {
            sy = maxY;
            edgeClamps += 1;
          }
          const x0 = sx | 0;
          const y0 = sy | 0;
          const fx = sx - x0;
          const fy = sy - y0;
          const i00 = (y0 * W + x0) << 2;
          const i01 = i00 + 4;
          const i10 = i00 + W4;
          const i11 = i10 + 4;
          const w00 = (1 - fx) * (1 - fy);
          const w01 = fx * (1 - fy);
          const w10 = (1 - fx) * fy;
          const w11 = fx * fy;
          // Interpolate straight-alpha colors with alpha weighting, so pulling
          // near a cut-out or antialiased edge does not add a dark fringe.
          writePremultipliedRgbaSample(src, i00, i01, i10, i11, w00, w01, w10, w11, dst, k);
        }
      }
      this.lastWarpEdgeClamps = edgeClamps;
      ctx.putImageData(output, 0, 0);
    }
    this.lastDrawMs = performance.now() - t0;
    this.drawMsTotal += this.lastDrawMs;
    this.frames += 1;
    this.reliefFrames += 1;
  }

  private schedule(): void {
    if (!this.ready || this.destroyed || this.pendingFrame) return;
    this.pendingFrame = requestAnimationFrame(this.tick);
  }

  private readonly tick = (): void => {
    this.pendingFrame = 0;
    if (!this.ready || this.destroyed) return;
    if (this.reducedMotion.matches) {
      // Respect the stillness preference as a state, not only as a different
      // easing speed: no pointer transition animates through.
      this.settleAtRest();
      this.draw();
      this.updateAuraLight();
      this.lastMotionAt = 0;
      return;
    }
    const now = performance.now();
    const delta = this.lastMotionAt === 0
      ? 1 / 60
      : Math.min(MAX_FRAME_SECONDS, Math.max(1 / 1000, (now - this.lastMotionAt) / 1000));
    this.lastMotionAt = now;
    let again = false;

    let [strength, strengthVelocity] = criticallyDampedStep(
      this.gravityStrength, this.gravityStrengthVelocity, this.targetPull, delta, LIGHT_SMOOTH_TIME,
    );
    if (Math.abs(strength - this.targetPull) <= MOTION_EPSILON && Math.abs(strengthVelocity) <= MOTION_VELOCITY_EPSILON) {
      strength = this.targetPull;
      strengthVelocity = 0;
    } else {
      again = true;
    }
    this.gravityStrength = strength;
    this.gravityStrengthVelocity = strengthVelocity;

    let lampAtTarget = true;
    for (let i = 0; i < 3; i++) {
      const [position, velocity] = criticallyDampedStep(
        this.lamp[i], this.lampVelocity[i], this.targetLamp[i], delta, LIGHT_SMOOTH_TIME,
      );
      this.lamp[i] = position;
      this.lampVelocity[i] = velocity;
      if (Math.abs(position - this.targetLamp[i]) > MOTION_EPSILON || Math.abs(velocity) > MOTION_VELOCITY_EPSILON) {
        lampAtTarget = false;
      }
    }
    if (lampAtTarget) {
      this.lamp.set(this.targetLamp);
      this.lampVelocity.fill(0);
    } else {
      again = true;
    }

    let [gx, gvx] = criticallyDampedStep(
      this.gravityX, this.gravityVelocityX, this.targetGravityX, delta, LIGHT_SMOOTH_TIME,
    );
    let [gy, gvy] = criticallyDampedStep(
      this.gravityY, this.gravityVelocityY, this.targetGravityY, delta, LIGHT_SMOOTH_TIME,
    );
    if (Math.abs(gx - this.targetGravityX) <= POSITION_EPSILON) {
      gx = this.targetGravityX;
      gvx = 0;
    }
    if (Math.abs(gy - this.targetGravityY) <= POSITION_EPSILON) {
      gy = this.targetGravityY;
      gvy = 0;
    }
    this.gravityX = gx;
    this.gravityVelocityX = gvx;
    this.gravityY = gy;
    this.gravityVelocityY = gvy;
    if (gvx !== 0 || gvy !== 0) again = true;

    if (this.targetPull === 0 && this.gravityStrength === 0) {
      // Nothing is visible now. Finish retiring the transient values so the
      // next visit starts cleanly at its new pointer position.
      this.lamp.set(DEFAULT_LAMP);
      this.targetLamp.set(DEFAULT_LAMP);
      this.lampVelocity.fill(0);
      this.gravityX = this.targetGravityX;
      this.gravityY = this.targetGravityY;
      this.gravityVelocityX = 0;
      this.gravityVelocityY = 0;
      again = false;
    }
    this.draw();
    this.updateAuraLight();
    if (again) {
      this.schedule();
    } else {
      this.lastMotionAt = 0;
    }
  };

  private readonly onReducedMotionChange = (): void => {
    if (!this.ready || this.destroyed || !this.reducedMotion.matches) return;
    // The OS preference can change while a settled pointer light is still on
    // screen. No animation is pending then, so settle on this event instead of
    // waiting for a pointer move that reduced mode deliberately ignores.
    if (this.pendingFrame) cancelAnimationFrame(this.pendingFrame);
    this.pendingFrame = 0;
    this.settleAtRest();
    this.draw();
    this.updateAuraLight();
    this.lastMotionAt = 0;
  };

  private settleAtRest(): void {
    this.targetPull = 0;
    this.gravityStrength = 0;
    this.gravityStrengthVelocity = 0;
    this.targetLamp.set(DEFAULT_LAMP);
    this.lamp.set(DEFAULT_LAMP);
    this.lampVelocity.fill(0);
    this.gravityX = this.targetGravityX = this.W / 2;
    this.gravityY = this.targetGravityY = this.H / 2;
    this.gravityVelocityX = 0;
    this.gravityVelocityY = 0;
    this.canvas.classList.remove("is-awake");
  }

  private canBeOverArtwork(target: EventTarget | null): boolean {
    if (target === this.canvas) return true;
    // Captions are deliberately transparent to the pointer: moving over the
    // words is still moving over the same picture underneath.
    return target instanceof Element && target.closest(".caption-card") !== null;
  }

  private readonly onPointer = (event: PointerEvent): void => {
    if (!this.ready || this.destroyed || !event.isPrimary || this.reducedMotion.matches) return;
    if (!this.canBeOverArtwork(event.target)) {
      this.release();
      return;
    }
    const rect = this.canvas.getBoundingClientRect();
    const point = reliefPointFromPointer(event.clientX, event.clientY, rect, this.W, this.H, this.fit);
    if (!point) {
      this.release();
      return;
    }
    const nx = (event.clientX - rect.left) / rect.width;
    const ny = (event.clientY - rect.top) / rect.height;
    const nextLamp = lampFromPointer(nx, ny);
    this.targetLamp.set(nextLamp);
    if (this.depth > 0) {
      if (this.targetPull === 0 && this.gravityStrength === 0) {
        // The pool is completely invisible, so its new starting point cannot
        // flash. While any light remains it glides from where it actually is.
        this.gravityX = point[0];
        this.gravityY = point[1];
        this.gravityVelocityX = 0;
        this.gravityVelocityY = 0;
      }
      this.targetGravityX = point[0];
      this.targetGravityY = point[1];
      this.targetPull = 1;
      this.canvas.classList.add("is-awake");
    }
    this.updateAuraBox(rect);
    this.schedule();
  };

  private readonly onPointerEnd = (event: PointerEvent): void => {
    // A mouse click (for example looping a caption) does not end illumination;
    // leaving the artwork or releasing a touch/pen contact does.
    if (event.pointerType !== "mouse") this.release();
  };

  private release(): void {
    if (!this.ready || this.destroyed) return;
    this.targetLamp.set(DEFAULT_LAMP);
    this.targetPull = 0;
    this.canvas.classList.remove("is-awake");
    if (this.depth <= 0) return;
    if (this.reducedMotion.matches) {
      this.settleAtRest();
      this.draw();
      this.updateAuraLight();
      this.lastMotionAt = 0;
      return;
    }
    this.schedule();
  }

  private readonly onWindowPointerOut = (event: PointerEvent): void => {
    if (event.relatedTarget) return;
    this.release();
  };

  private readonly onWindowBlur = (): void => {
    this.release();
  };

  private readonly onAnimationEnd = (): void => {
    if (!this.ready) return;
    this.layoutCanvas();
    this.scheduleAuraSync();
  };

  private readonly onContainerResize = (): void => {
    if (!this.ready || this.destroyed) return;
    this.layoutCanvas();
    this.scheduleAuraSync();
  };

  private scheduleAuraSync(): void {
    if (!this.ready || this.destroyed || this.pendingAuraFrame) return;
    // WebView2 can return the previous transformed box while the committed
    // layout is still one frame away. Measure only on the following frame.
    this.pendingAuraFrame = requestAnimationFrame(() => {
      this.pendingAuraFrame = requestAnimationFrame(() => {
        this.pendingAuraFrame = 0;
        if (!this.ready || this.destroyed) return;
        this.updateAuraBox();
        this.updateAuraLight();
      });
    });
  };

  private layoutCanvas(): void {
    if (this.fit !== "cover" || !this.W || !this.H) return;
    const host = this.canvas.parentElement;
    if (!host) return;
    const bounds = host.getBoundingClientRect();
    if (bounds.width <= 0 || bounds.height <= 0) return;
    const scale = Math.max(bounds.width / this.W, bounds.height / this.H);
    const width = this.W * scale;
    const height = this.H * scale;
    this.canvas.style.width = `${width}px`;
    this.canvas.style.height = `${height}px`;
    this.canvas.style.left = `${(bounds.width - width) / 2}px`;
    this.canvas.style.top = `${(bounds.height - height) / 2}px`;
    this.canvas.style.right = "auto";
    this.canvas.style.bottom = "auto";
  }

  private updateAuraBox(rect?: DOMRect): void {
    if (!this.ready) return;
    const box = rect ?? this.canvas.getBoundingClientRect();
    const parent = this.aura.offsetParent as HTMLElement | null;
    const parentRect = parent?.getBoundingClientRect();
    const left = box.left - (parentRect?.left ?? 0) - (parent?.clientLeft ?? 0);
    const top = box.top - (parentRect?.top ?? 0) - (parent?.clientTop ?? 0);
    this.aura.style.left = `${left}px`;
    this.aura.style.top = `${top}px`;
    this.aura.style.width = `${box.width}px`;
    this.aura.style.height = `${box.height}px`;
  }

  private updateAuraLight(): void {
    if (!this.ready) return;
    const box = this.canvas.getBoundingClientRect();
    const painted = paintedRectFor(box, this.W, this.H, this.fit);
    const [vx, vy] = viewportPointFor(this.gravityX, this.gravityY, box, this.W, this.H, this.fit);
    const auraBox = this.aura.getBoundingClientRect();
    this.auraX = vx - auraBox.left;
    this.auraY = vy - auraBox.top;
    this.auraRadius = auraRadiusForPaintedWidth(painted.width);
    this.aura.style.setProperty("--relief-aura-x", `${this.auraX.toFixed(1)}px`);
    this.aura.style.setProperty("--relief-aura-y", `${this.auraY.toFixed(1)}px`);
    this.aura.style.setProperty("--relief-aura-r", `${this.auraRadius}px`);
    const strength = this.gravityStrength * Math.min(1, this.depth / DEFAULT_DEPTH);
    this.aura.style.setProperty("--relief-aura-strength", strength.toFixed(4));
  }
}
