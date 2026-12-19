import assert from "node:assert/strict";
import test from "node:test";
import {
  POSTCARD_MAX_HEIGHT,
  POSTCARD_SCALES,
  layoutPostcardText,
} from "../src/postcardLayout.ts";

const fit = (subtitleLines, privateLines) => {
  for (const scale of POSTCARD_SCALES) {
    const layout = layoutPostcardText(subtitleLines, privateLines, scale);
    if (layout.height <= POSTCARD_MAX_HEIGHT) return { ...layout, scale };
  }
  return null;
};

test("ordinary and wrapped eight-hundred-character notes keep the full-size layout", () => {
  const ordinary = fit(0, 0);
  assert.equal(ordinary.scale, 1);
  assert.equal(ordinary.height, 900);
  // 800 full-width characters need at most ceil(800 / 29) = 28 lines at 35px.
  const longUnbrokenNote = fit(0, 28);
  assert.equal(longUnbrokenNote.scale, 1);
  assert.ok(longUnbrokenNote.height < POSTCARD_MAX_HEIGHT);
});

test("hard line breaks tighten the text before exceeding the PNG ceiling", () => {
  const original = layoutPostcardText(0, 151, 1);
  assert.ok(original.height > POSTCARD_MAX_HEIGHT);
  const compact = fit(0, 151);
  assert.ok(compact);
  assert.ok(compact.scale < 1);
  assert.ok(compact.height <= POSTCARD_MAX_HEIGHT);
  assert.equal(compact.privateFontSize, Math.round(29 * compact.scale));
  assert.equal(compact.privateLineHeight, Math.round(48 * compact.scale));
  assert.ok(compact.privateFontSize >= 17);
});

test("extreme but legal newline counts are refused before an invalid canvas is allocated", () => {
  for (const [subtitleLines, privateLines] of [
    [0, 800],
    [240, 800],
    [100, 800],
    [240, 400],
  ]) {
    assert.equal(fit(subtitleLines, privateLines), null);
  }
  // The tightest readable body fits 258 private one-character lines and all
  // 240 subtitle line breaks. Just beyond those bounds the error is explicit.
  assert.equal(fit(0, 258).height, 7991);
  assert.equal(fit(0, 259), null);
  assert.ok(fit(240, 0));
});

test("every layout selected for varied line counts stays within the export dimensions", () => {
  for (let subtitle = 0; subtitle <= 260; subtitle += 1) {
    for (let privateLines = 0; privateLines <= 320; privateLines += 1) {
      const selected = fit(subtitle, privateLines);
      if (!selected) continue;
      assert.ok(selected.height >= 900 && selected.height <= POSTCARD_MAX_HEIGHT);
      assert.ok(selected.subtitleLineHeight >= 30);
      assert.ok(selected.privateLineHeight >= 28);
    }
  }
});
