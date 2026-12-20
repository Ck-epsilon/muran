import assert from "node:assert/strict";
import test from "node:test";
import {
  RELIEF_MAX_EDGE,
  auraRadiusForPaintedWidth,
  clampReliefDepth,
  clampSourcePoint,
  criticallyDampedStep,
  localLightWeight,
  lampFromPointer,
  paintedRectFor,
  reliefImageBytesAreAnimated,
  reliefCanRelightPath,
  reliefNeedsStillProbe,
  reliefPointFromPointer,
  reliefSizeFor,
  viewportPointFor,
  writePremultipliedRgbaSample,
} from "../src/reliefMath.ts";

test("working buffers preserve aspect ratio and fit a 960-pixel edge without upscaling", () => {
  assert.deepEqual(reliefSizeFor(1600, 1200), { width: 960, height: 720 });
  assert.deepEqual(reliefSizeFor(8000, 4500), { width: 960, height: 540 });
  assert.deepEqual(reliefSizeFor(1000, 3000), { width: 320, height: 960 });
  assert.deepEqual(reliefSizeFor(960, 960), { width: 960, height: 960 });
  assert.deepEqual(reliefSizeFor(320, 200), { width: 320, height: 200 });
  for (const [width, height] of [[1600, 1200], [8000, 4500], [1000, 3000], [333, 777], [17, 13]]) {
    const size = reliefSizeFor(width, height);
    assert.ok(Math.max(size.width, size.height) <= RELIEF_MAX_EDGE);
    assert.ok(Math.abs(size.width / size.height - width / height) < 0.01);
  }
  assert.throws(() => reliefSizeFor(0, 10));
  assert.throws(() => reliefSizeFor(10, Number.NaN));
});

test("relief depth stays within zero to one hundred and non-finite input falls back", () => {
  assert.equal(clampReliefDepth(-20), 0);
  assert.equal(clampReliefDepth(65), 65);
  assert.equal(clampReliefDepth(101), 100);
  assert.equal(clampReliefDepth(Number.NaN), 65);
  assert.equal(clampReliefDepth(Number.POSITIVE_INFINITY), 65);
});

test("pointer light spans the visible surface and always stays a unit vector", () => {
  assert.deepEqual(lampFromPointer(0.5, 0.5), [0, 0, 1]);
  assert.deepEqual(lampFromPointer(-3, 2), lampFromPointer(0, 1));
  const left = lampFromPointer(0, 0.5);
  const right = lampFromPointer(1, 0.5);
  assert.ok(left[0] < 0 && right[0] > 0);
  assert.equal(left[1], 0);
  for (const [x, y] of [[0, 0], [1, 1], [0.27, 0.81], [-1, 9]]) {
    const lamp = lampFromPointer(x, y);
    assert.ok(Math.abs(Math.hypot(...lamp) - 1) < 1e-12);
    assert.ok(lamp[2] > 0);
  }
});

test("light response accelerates continuously and settles without overshoot", () => {
  let position = 0;
  let velocity = 0;
  const positions = [];
  const velocities = [];
  for (let frame = 0; frame < 60; frame++) {
    [position, velocity] = criticallyDampedStep(position, velocity, 1, 1 / 60, 0.15);
    positions.push(position);
    velocities.push(velocity);
  }
  // A target change, including a pointer teleporting across the picture,
  // cannot become a one-frame brightness jump.
  assert.ok(positions[0] > 0 && positions[0] < 0.035);
  assert.ok(velocities[0] > 0 && velocities[0] < 3);
  for (let i = 1; i < positions.length; i++) {
    assert.ok(positions[i] > positions[i - 1], "no overshoot or reversal");
    assert.ok(positions[i] <= 1, "never exceeds the target");
    assert.ok(positions[i] - positions[i - 1] < 0.1, "no one-frame jump: even the fastest step moves under 10%");
  }
  assert.ok(positions.at(-1) > 0.999);
  assert.ok(Math.abs(velocity) < 0.001);
  // Stepping twice at 120 Hz is the same exact curve as once at 60 Hz.
  let p = 0.23;
  let v = -0.4;
  [p, v] = criticallyDampedStep(p, v, 0.8, 1 / 60, 0.099);
  let p2 = 0.23;
  let v2 = -0.4;
  [p2, v2] = criticallyDampedStep(p2, v2, 0.8, 1 / 120, 0.099);
  [p2, v2] = criticallyDampedStep(p2, v2, 0.8, 1 / 120, 0.099);
  assert.ok(Math.abs(p - p2) < 1e-14);
  assert.ok(Math.abs(v - v2) < 1e-14);
  assert.deepEqual(criticallyDampedStep(p, v, 0.8, 0, 0.1), [p, v]);
  assert.deepEqual(criticallyDampedStep(p, v, 0.8, -1, 0.1), [p, v]);
});

test("local pointer light vanishes smoothly at its boundary and never lights the whole picture", () => {
  assert.equal(localLightWeight(0, 100, 0.6), 0.6);
  assert.equal(localLightWeight(49, 100, 0.6), 0.6 * 0.51 * 0.51);
  assert.equal(localLightWeight(100, 100, 0.6), 0);
  assert.equal(localLightWeight(140, 100, 0.6), 0);
  assert.equal(localLightWeight(0, 100, 0), 0);
  assert.equal(localLightWeight(-5, 100, 0.6), 0);
  assert.equal(localLightWeight(0, 0, 0.6), 0);
  let previous = 0.6;
  for (let d2 = 1; d2 <= 100; d2++) {
    const weight = localLightWeight(d2, 100, 0.6);
    assert.ok(weight <= previous && weight >= 0);
    previous = weight;
  }
  assert.equal(previous, 0);
});

test("contain and cover map only visible artwork pixels to the buffer", () => {
  const box = { left: 100, top: 50, width: 1000, height: 600 };
  const contain = paintedRectFor(box, 1000, 1000, "contain");
  assert.deepEqual(contain, { left: 300, top: 50, width: 600, height: 600 });
  const cover = paintedRectFor(box, 1000, 1000, "cover");
  assert.deepEqual(cover, { left: 100, top: -150, width: 1000, height: 1000 });
  assert.deepEqual(reliefPointFromPointer(420, 350, box, 1000, 1000, "contain"), [200, 500]);
  // The left letterbox is visible DOM, but not painted picture: no reaction.
  assert.equal(reliefPointFromPointer(200, 350, box, 1000, 1000, "contain"), null);
  assert.deepEqual(reliefPointFromPointer(300, 50, box, 1000, 1000, "contain"), [0, 0]);
  // Cover crops, so the viewport corners address points inside the buffer.
  assert.deepEqual(reliefPointFromPointer(100, 50, box, 1000, 1000, "cover"), [0, 200]);
  assert.deepEqual(reliefPointFromPointer(1100, 650, box, 1000, 1000, "cover"), [999, 800]);
  assert.deepEqual(reliefPointFromPointer(600, 350, box, 1000, 1000, "cover"), [500, 500]);
});

test("gravitational center maps back to exactly the pointer on both fit modes", () => {
  const box = { left: 40, top: 30, width: 720, height: 900 };
  for (const fit of ["contain", "cover"]) {
    for (const [width, height] of [[960, 540], [640, 960], [960, 720], [960, 960]]) {
      const point = [321.25, 456.5];
      const viewport = viewportPointFor(point[0], point[1], box, width, height, fit);
      const back = reliefPointFromPointer(viewport[0], viewport[1], box, width, height, fit);
      assert.ok(back);
      assert.ok(Math.abs(back[0] - point[0]) < 1e-8);
      assert.ok(Math.abs(back[1] - point[1]) < 1e-8);
    }
  }
});

test("aura radius follows painted width with the approved warm-halo floor", () => {
  assert.equal(auraRadiusForPaintedWidth(1536), 261);
  assert.equal(auraRadiusForPaintedWidth(500), 100);
  assert.equal(auraRadiusForPaintedWidth(0), 100);
});

test("radial sampling clamps on both sides and never wraps or reads a negative texel", () => {
  const width = 960;
  const height = 720;
  assert.deepEqual(clampSourcePoint(-0.01, -0.01, width, height), [0, 0, 2]);
  assert.deepEqual(clampSourcePoint(width, height, width, height), [width - 1.0001, height - 1.0001, 2]);
  assert.deepEqual(clampSourcePoint(0.2, 3.4, width, height), [0.2, 3.4, 0]);
  for (const [x, y] of [[-1e6, 1e6], [-1, -1], [width, height], [width + 0.2, -0.2], [width / 2, height / 2]]) {
    const [sx, sy] = clampSourcePoint(x, y, width, height);
    assert.ok(sx >= 0 && sx <= width - 1);
    assert.ok(sy >= 0 && sy <= height - 1);
    assert.equal(Math.trunc(sx), Math.min(width - 1, Math.trunc(sx)));
    assert.equal(Math.trunc(sy), Math.min(height - 1, Math.trunc(sy)));
  }
});

test("GIF stays native and PNG/WebP are routed through animation inspection", () => {
  assert.equal(reliefCanRelightPath("C:\\library\\night.GIF"), false);
  assert.equal(reliefCanRelightPath("/library/moon.gif"), false);
  assert.equal(reliefCanRelightPath("C:\\library\\night.png"), true);
  assert.equal(reliefCanRelightPath("C:\\library\\night.jpg"), true);
  assert.equal(reliefCanRelightPath("C:\\library\\night.webp"), true);
  assert.equal(reliefCanRelightPath("C:\\library\\gif-notes\\still.png"), true);
  assert.equal(reliefNeedsStillProbe("C:\\library\\night.PNG"), true);
  assert.equal(reliefNeedsStillProbe("C:\\library\\night.webp"), true);
  assert.equal(reliefNeedsStillProbe("C:\\library\\night.gif"), false);
  assert.equal(reliefNeedsStillProbe("C:\\library\\night.jpg"), false);
});

test("actual APNG, animated WebP and GIF bytes are distinguished from still containers", () => {
  const bytes = (...parts) => new Uint8Array(parts.flatMap((part) => typeof part === "number" ? [part] : Array.from(part)));
  const u32be = (value) => [value >>> 24 & 255, value >>> 16 & 255, value >>> 8 & 255, value & 255];
  const pngChunk = (type, data = []) => [...u32be(data.length), ...[...type].map((c) => c.charCodeAt(0)), ...data, 0, 0, 0, 0];
  const pngHeader = [137, 80, 78, 71, 13, 10, 26, 10];
  assert.equal(reliefImageBytesAreAnimated(bytes(pngHeader, pngChunk("IHDR", [0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0, 0, 0]), pngChunk("acTL", [...u32be(2), 0, 0, 0, 0]), pngChunk("IDAT"))), true);
  assert.equal(reliefImageBytesAreAnimated(bytes(pngHeader, pngChunk("IHDR"), pngChunk("acTL", [...u32be(1), 0, 0, 0, 0]), pngChunk("IDAT"))), false);
  assert.equal(reliefImageBytesAreAnimated(bytes(pngHeader, pngChunk("IDAT"), pngChunk("acTL", [...u32be(2), 0, 0, 0, 0]))), false);
  assert.equal(reliefImageBytesAreAnimated(bytes(pngHeader, pngChunk("IHDR"))), false);
  const webpChunk = (type, data) => [[...type].map((c) => c.charCodeAt(0)), data.length & 255, data.length >>> 8 & 255, 0, 0, ...data, ...(data.length & 1 ? [0] : [])].flat();
  const webpContainer = (chunks) => bytes([...Buffer.from("RIFF")], 0, 1, 0, 0, [...Buffer.from("WEBP")], chunks);
  assert.equal(reliefImageBytesAreAnimated(webpContainer(webpChunk("VP8X", [0x12, 0, 0, 0, 0, 0, 0, 0, 0, 0]))), true);
  assert.equal(reliefImageBytesAreAnimated(webpContainer(webpChunk("VP8X", [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0]))), false);
  assert.equal(reliefImageBytesAreAnimated(webpContainer(webpChunk("ANIM", [0, 0, 0, 0, 0, 0]))), true);
  assert.equal(reliefImageBytesAreAnimated(bytes([...Buffer.from("GIF89a")], 0, 0)), true);
  assert.equal(reliefImageBytesAreAnimated(bytes([0xff, 0xd8, 0xff, 0xe0, 0, 0])), false);
  assert.equal(reliefImageBytesAreAnimated(new Uint8Array()), false);
});

test("radial pulls preserve straight colors with alpha-weighted bilinear sampling", () => {
  const rgba = (...values) => new Uint8ClampedArray(values.flat());
  // One antialiased white texel next to transparent ones. Straight RGB
  // averaging would halve its color, on top of alpha, making a dark fringe.
  const edge = rgba([255, 255, 255, 128], [11, 77, 199, 0], [4, 15, 80, 0], [9, 31, 63, 0]);
  const target = new Uint8ClampedArray(4);
  writePremultipliedRgbaSample(edge, 0, 4, 8, 12, 0.5, 0.5, 0, 0, target, 0);
  assert.deepEqual(Array.from(target), [255, 255, 255, 64]);
  // A more opaque red and a half-transparent blue: color is weighted by
  // coverage, not simply averaged alongside the alpha channel.
  const colored = rgba([255, 0, 0, 255], [0, 0, 255, 128], [0, 255, 0, 0], [255, 0, 255, 0]);
  writePremultipliedRgbaSample(colored, 0, 4, 8, 12, 0.25, 0.25, 0.25, 0.25, target, 0);
  assert.deepEqual(Array.from(target), [170, 0, 85, 96]);
  // Completely transparent neighbors disappear and opaque mixing stays exact.
  writePremultipliedRgbaSample(rgba([0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0], [0, 0, 0, 0]), 0, 4, 8, 12, 0.25, 0.25, 0.25, 0.25, target, 0);
  assert.deepEqual(Array.from(target), [0, 0, 0, 0]);
  const opaque = rgba([100, 200, 30, 255], [200, 100, 90, 255], [20, 40, 180, 255], [80, 60, 70, 255]);
  writePremultipliedRgbaSample(opaque, 0, 4, 8, 12, 0.25, 0.25, 0.25, 0.25, target, 0);
  assert.deepEqual(Array.from(target), [100, 100, 92, 255]);
});
