export const POSTCARD_WIDTH = 1200;
export const POSTCARD_ART_HEIGHT = 520;
export const POSTCARD_PAD = 76;
export const POSTCARD_CONTENT_WIDTH = POSTCARD_WIDTH - POSTCARD_PAD * 2;
/** The same ceiling enforced by export_postcard before anything is written. */
export const POSTCARD_MAX_HEIGHT = 8000;

/** Largest readable layout first. The tightest scale still fits roughly 250
 * deliberately short lines; beyond that the studio explains what to change
 * instead of producing an image the backend must reject. */
export const POSTCARD_SCALES = [1, 0.94, 0.88, 0.82, 0.76, 0.7, 0.64, 0.58] as const;

export interface PostcardTextLayout {
  subtitleFontSize: number;
  subtitleLineHeight: number;
  privateFontSize: number;
  privateLineHeight: number;
  headerStart: number;
  subtitleStart: number;
  dividerY: number;
  height: number;
}

/** Pure geometry shared by canvas painting and the boundary tests. */
export function layoutPostcardText(
  subtitleLines: number,
  privateLines: number,
  scale: number,
): PostcardTextLayout {
  const subtitleFontSize = Math.round(35 * scale);
  const subtitleLineHeight = Math.round(52 * scale);
  const privateFontSize = Math.round(29 * scale);
  const privateLineHeight = Math.round(48 * scale);
  const headerStart = POSTCARD_ART_HEIGHT + 67;
  const subtitleStart = headerStart + 38;
  let bottom = subtitleStart + Math.max(0, subtitleLines - 1) * subtitleLineHeight;
  if (subtitleLines > 0) bottom += Math.round(42 * scale);
  const dividerY = bottom + 22;
  let cursor = dividerY + 25;
  if (privateLines > 0) {
    cursor += Math.round(32 * scale);
    cursor += privateLines * privateLineHeight;
  }
  return {
    subtitleFontSize,
    subtitleLineHeight,
    privateFontSize,
    privateLineHeight,
    headerStart,
    subtitleStart,
    dividerY,
    height: Math.max(900, Math.ceil(cursor + 76)),
  };
}
