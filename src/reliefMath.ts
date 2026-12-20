/**
 * Small, dependency-free parts of the artwork relief. Kept separate from the
 * pixel loops so their geometry can be checked without a browser.
 */

export const RELIEF_MAX_EDGE = 960;
export const RELIEF_DEFAULT_DEPTH = 65;
export const RELIEF_MAX_DEPTH = 100;
export const PULL_RADIUS_FRACTION = 0.17;
export const PULL_DEPTH = 0.42;

export type ReliefFit = "cover" | "contain";

export type ReliefSize = {
  width: number;
  height: number;
};

export type ViewportRect = {
  left: number;
  top: number;
  width: number;
  height: number;
};

/** Fit inside 960 px on the longest edge, keeping the original aspect ratio. */
export function reliefSizeFor(sourceWidth: number, sourceHeight: number): ReliefSize {
  if (!Number.isFinite(sourceWidth) || !Number.isFinite(sourceHeight) || sourceWidth < 1 || sourceHeight < 1) {
    throw new Error("画片尺寸无效");
  }
  const scale = Math.min(1, RELIEF_MAX_EDGE / Math.max(sourceWidth, sourceHeight));
  return {
    width: Math.max(1, Math.round(sourceWidth * scale)),
    height: Math.max(1, Math.round(sourceHeight * scale)),
  };
}

export function clampReliefDepth(depth: number): number {
  if (!Number.isFinite(depth)) return RELIEF_DEFAULT_DEPTH;
  return Math.min(RELIEF_MAX_DEPTH, Math.max(0, depth));
}

/** All GIFs, including single-frame ones, stay on their original <img>. */
export function reliefCanRelightPath(path: string): boolean {
  return !/\.gif$/i.test(path);
}

/** PNG and WebP can carry animation, so inspect the actual bytes before relighting. */
export function reliefNeedsStillProbe(path: string): boolean {
  return /\.(?:png|webp)$/i.test(path);
}

/**
 * Read only the animation signalling of a local image container. GIF is
 * always native; APNG advertises its frame count in acTL before IDAT, and an
 * animated WebP has the animation bit in VP8X (or ANIM/ANMF top-level chunks).
 * Unknown or truncated input is not treated as animated.
 */
export function reliefImageBytesAreAnimated(bytes: Uint8Array): boolean {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const ascii = (start: number, length: number) => String.fromCharCode(...bytes.subarray(start, start + length));
  if (bytes.length >= 6 && (ascii(0, 6) === "GIF87a" || ascii(0, 6) === "GIF89a")) return true;
  if (bytes.length >= 8 && view.getUint32(0) === 0x89504e47 && view.getUint32(4) === 0x0d0a1a0a) {
    let offset = 8;
    while (offset + 12 <= bytes.length) {
      const length = view.getUint32(offset);
      const type = ascii(offset + 4, 4);
      const end = offset + 12 + length;
      if (end > bytes.length) return false;
      if (type === "acTL" && length >= 8 && view.getUint32(offset + 8) > 1) return true;
      // APNG requires acTL to precede the default image's IDAT.
      if (type === "IDAT" || type === "IEND") return false;
      offset = end;
    }
    return false;
  }
  if (bytes.length >= 12 && ascii(0, 4) === "RIFF" && ascii(8, 4) === "WEBP") {
    let offset = 12;
    while (offset + 8 <= bytes.length) {
      const type = ascii(offset, 4);
      const length = view.getUint32(offset + 4, true);
      const data = offset + 8;
      const end = data + length;
      if (end > bytes.length) return false;
      if (type === "VP8X" && length >= 1 && (bytes[data] & 0x02) !== 0) return true;
      if (type === "ANIM" || type === "ANMF") return true;
      offset = end + (length & 1);
    }
  }
  return false;
}

export function normalizeDirection(x: number, y: number, z: number): [number, number, number] {
  const length = Math.hypot(x, y, z) || 1;
  return [x / length, y / length, z / length];
}

/**
 * The lamp follows the pointer across the visible artwork. Cover-cropped
 * pictures therefore still use the full left-to-right light range.
 */
export function lampFromPointer(x: number, y: number): [number, number, number] {
  const px = Math.max(0, Math.min(1, x));
  const py = Math.max(0, Math.min(1, y));
  return normalizeDirection((px * 2 - 1) * 0.68, (py * 2 - 1) * 0.82, 0.665);
}

/**
 * Advance a critically damped spring by one exact time step. A moving light
 * needs memory of both where it is and where it is going: following the
 * pointer's last event directly gives its high-frequency hand motion to every
 * shaded pixel. This second-order response has no step jump and no ringing.
 * The closed form stays stable for any positive delta; the engine caps a
 * delayed frame so a suspended window resumes the motion rather than skipping
 * across it.
 */
export function criticallyDampedStep(
  current: number,
  velocity: number,
  target: number,
  deltaSeconds: number,
  smoothTime: number,
): [number, number] {
  if (!(deltaSeconds > 0) || !(smoothTime > 0) || !Number.isFinite(current) || !Number.isFinite(target)) {
    return [current, velocity];
  }
  const omega = 2 / smoothTime;
  const displacement = current - target;
  const force = velocity + omega * displacement;
  const decay = Math.exp(-omega * deltaSeconds);
  return [
    target + (displacement + force * deltaSeconds) * decay,
    (velocity - omega * force * deltaSeconds) * decay,
  ];
}

/**
 * Spatial envelope of the pointer's local light. It is exactly zero at the
 * edge, with a zero slope there, so the surrounding picture only ever sees
 * its fixed base illumination. Strength includes the requested pointer mix.
 */
export function localLightWeight(distanceSquared: number, radiusSquared: number, strength: number): number {
  if (!(distanceSquared >= 0) || !(radiusSquared > 0) || !(strength > 0) || !(distanceSquared < radiusSquared)) return 0;
  const falloff = 1 - distanceSquared / radiusSquared;
  return strength * falloff * falloff;
}

/**
 * The rectangle actually painted by a replaced element with object-fit.
 * Returned coordinates are in the same viewport space as `box`.
 */
export function paintedRectFor(box: ViewportRect, width: number, height: number, fit: ReliefFit): ViewportRect {
  if (box.width <= 0 || box.height <= 0 || width <= 0 || height <= 0) return { left: box.left, top: box.top, width: 0, height: 0 };
  const scale = fit === "cover"
    ? Math.max(box.width / width, box.height / height)
    : Math.min(box.width / width, box.height / height);
  const paintedWidth = width * scale;
  const paintedHeight = height * scale;
  return {
    left: box.left + (box.width - paintedWidth) / 2,
    top: box.top + (box.height - paintedHeight) / 2,
    width: paintedWidth,
    height: paintedHeight,
  };
}

/** A pointer only drives the surface when it is over visible artwork pixels. */
export function pointerInPaintedRect(x: number, y: number, painted: ViewportRect): boolean {
  return painted.width > 0 && painted.height > 0
    && x >= painted.left && x <= painted.left + painted.width
    && y >= painted.top && y <= painted.top + painted.height;
}

/** Map a viewport pointer to the intrinsic pixels of the relief buffer. */
export function reliefPointFromPointer(
  clientX: number,
  clientY: number,
  box: ViewportRect,
  width: number,
  height: number,
  fit: ReliefFit,
): [number, number] | null {
  const painted = paintedRectFor(box, width, height, fit);
  if (!pointerInPaintedRect(clientX, clientY, painted)) return null;
  const x = (clientX - painted.left) / painted.width * width;
  const y = (clientY - painted.top) / painted.height * height;
  return [Math.max(0, Math.min(width - 1, x)), Math.max(0, Math.min(height - 1, y))];
}

/** Display-space center of a gravity-well pixel coordinate. */
export function viewportPointFor(pixelX: number, pixelY: number, box: ViewportRect, width: number, height: number, fit: ReliefFit): [number, number] {
  const painted = paintedRectFor(box, width, height, fit);
  return [painted.left + pixelX / width * painted.width, painted.top + pixelY / height * painted.height];
}

/** Warm halo diameter follows the artwork surface, with a comfortable floor. */
export function auraRadiusForPaintedWidth(paintedWidth: number): number {
  return Math.max(100, Math.round(paintedWidth * PULL_RADIUS_FRACTION));
}

/**
 * Double-ended clamp for a radial sample. The last representable texel is
 * W - 1.0001 / H - 1.0001 so the bilinear quad never steps past the buffer.
 */
export function clampSourcePoint(sx: number, sy: number, width: number, height: number): [number, number, number] {
  let clamps = 0;
  const maxX = width - 1.0001;
  const maxY = height - 1.0001;
  if (sx < 0) { sx = 0; clamps += 1; } else if (sx > maxX) { sx = maxX; clamps += 1; }
  if (sy < 0) { sy = 0; clamps += 1; } else if (sy > maxY) { sy = maxY; clamps += 1; }
  return [sx, sy, clamps];
}

/**
 * Store one bilinearly sampled RGBA texel from four byte offsets in `source`.
 * Canvas pixels are straight-alpha, so averaging their RGB directly would
 * darken antialiased edges next to fully transparent texels. Weight color by
 * alpha for the interpolation, then un-premultiply for ImageData.
 */
export function writePremultipliedRgbaSample(
  source: Uint8ClampedArray,
  i00: number,
  i01: number,
  i10: number,
  i11: number,
  w00: number,
  w01: number,
  w10: number,
  w11: number,
  target: Uint8ClampedArray,
  out: number,
): void {
  const a00 = source[i00 + 3];
  const a01 = source[i01 + 3];
  const a10 = source[i10 + 3];
  const a11 = source[i11 + 3];
  const alpha = a00 * w00 + a01 * w01 + a10 * w10 + a11 * w11;
  if (alpha <= 0) {
    target[out] = 0;
    target[out + 1] = 0;
    target[out + 2] = 0;
    target[out + 3] = 0;
    return;
  }
  if (a00 === 255 && a01 === 255 && a10 === 255 && a11 === 255) {
    target[out] = source[i00] * w00 + source[i01] * w01 + source[i10] * w10 + source[i11] * w11;
    target[out + 1] = source[i00 + 1] * w00 + source[i01 + 1] * w01 + source[i10 + 1] * w10 + source[i11 + 1] * w11;
    target[out + 2] = source[i00 + 2] * w00 + source[i01 + 2] * w01 + source[i10 + 2] * w10 + source[i11 + 2] * w11;
    target[out + 3] = 255;
    return;
  }
  const invAlpha = 1 / alpha;
  const p00 = a00 * w00;
  const p01 = a01 * w01;
  const p10 = a10 * w10;
  const p11 = a11 * w11;
  target[out] = (source[i00] * p00 + source[i01] * p01 + source[i10] * p10 + source[i11] * p11) * invAlpha;
  target[out + 1] = (source[i00 + 1] * p00 + source[i01 + 1] * p01 + source[i10 + 1] * p10 + source[i11 + 1] * p11) * invAlpha;
  target[out + 2] = (source[i00 + 2] * p00 + source[i01 + 2] * p01 + source[i10 + 2] * p10 + source[i11 + 2] * p11) * invAlpha;
  target[out + 3] = alpha;
}
