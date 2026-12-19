import { convertFileSrc } from "@tauri-apps/api/core";
import type { Annotation } from "./types";
import { formatTime, titleGlyph } from "./ui";
import {
  POSTCARD_ART_HEIGHT,
  POSTCARD_CONTENT_WIDTH,
  POSTCARD_MAX_HEIGHT,
  POSTCARD_PAD,
  POSTCARD_SCALES,
  POSTCARD_WIDTH,
  layoutPostcardText,
  type PostcardTextLayout,
} from "./postcardLayout";

const WIDTH = POSTCARD_WIDTH;
const ART_HEIGHT = POSTCARD_ART_HEIGHT;
const PAD = POSTCARD_PAD;
const CONTENT_WIDTH = POSTCARD_CONTENT_WIDTH;
const SANS = '"Microsoft YaHei UI", "Microsoft YaHei", "Noto Sans SC", "PingFang SC", sans-serif';
const SERIF = '"Songti SC", "STSong", "SimSun", "Noto Serif SC", serif';

async function loadArtwork(path: string): Promise<ImageBitmap> {
  const response = await fetch(convertFileSrc(path));
  if (!response.ok) throw new Error("artwork fetch failed");
  return createImageBitmap(await response.blob());
}

function roundedRect(
  context: CanvasRenderingContext2D,
  x: number,
  y: number,
  width: number,
  height: number,
  radius: number,
) {
  context.beginPath();
  context.moveTo(x + radius, y);
  context.arcTo(x + width, y, x + width, y + height, radius);
  context.arcTo(x + width, y + height, x, y + height, radius);
  context.arcTo(x, y + height, x, y, radius);
  context.arcTo(x, y, x + width, y, radius);
  context.closePath();
}

function fitText(context: CanvasRenderingContext2D, text: string, maxWidth: number) {
  if (context.measureText(text).width <= maxWidth) return text;
  const characters = Array.from(text);
  while (characters.length > 1 && context.measureText(`${characters.join("")}…`).width > maxWidth) {
    characters.pop();
  }
  return `${characters.join("")}…`;
}

function wrapText(context: CanvasRenderingContext2D, text: string, maxWidth: number) {
  const result: string[] = [];
  for (const paragraph of text.replace(/\r\n?/g, "\n").split("\n")) {
    let line = "";
    for (const character of Array.from(paragraph)) {
      const candidate = line + character;
      if (line && context.measureText(candidate).width > maxWidth) {
        result.push(line.trimEnd());
        line = character.trimStart();
      } else {
        line = candidate;
      }
    }
    result.push(line.trimEnd());
  }
  return result;
}

function drawMonogram(context: CanvasRenderingContext2D, title: string) {
  const sky = context.createLinearGradient(0, 0, WIDTH, ART_HEIGHT);
  sky.addColorStop(0, "#351925");
  sky.addColorStop(0.52, "#673846");
  sky.addColorStop(1, "#1d1119");
  context.fillStyle = sky;
  context.fillRect(0, 0, WIDTH, ART_HEIGHT);
  context.fillStyle = "rgba(248, 217, 186, 0.07)";
  context.font = `600 430px ${SERIF}`;
  context.textAlign = "center";
  context.textBaseline = "middle";
  context.fillText(titleGlyph(title), WIDTH / 2, ART_HEIGHT / 2 - 4);
  context.strokeStyle = "rgba(238, 195, 156, 0.2)";
  context.lineWidth = 1.5;
  context.beginPath();
  context.moveTo(WIDTH / 2, 120);
  context.lineTo(WIDTH / 2, ART_HEIGHT - 120);
  context.stroke();
  context.textAlign = "left";
  context.textBaseline = "alphabetic";
}

/** Paint a self-contained, static postcard. The whole subtitle and private
 * note stay in one image; long text tightens the body up to a legible minimum,
 * and excessive hard breaks are explained before an invalid canvas is emitted. */
export async function paintPostcard(canvas: HTMLCanvasElement, note: Annotation) {
  const context = canvas.getContext("2d");
  if (!context) throw new Error("这台设备无法创建明信片画布。");
  await document.fonts?.ready;
  let artwork: ImageBitmap | null = null;
  if (note.artwork) {
    try {
      artwork = await loadArtwork(note.artwork);
    } catch {
      throw new Error("插画局部未能载入。请确认插画还在原处，再把这张旁注做成明信片。");
    }
  }
  // Canvas sizing resets its bitmap and context state. Measure first on a
  // generously tall scratch surface, then allocate the final static image.
  canvas.width = WIDTH;
  canvas.height = POSTCARD_MAX_HEIGHT;
  let layout: PostcardTextLayout | null = null;
  let subtitle: string[] = [];
  let privateLines: string[] = [];
  for (const scale of POSTCARD_SCALES) {
    const metrics = layoutPostcardText(0, 0, scale);
    context.font = `500 ${metrics.subtitleFontSize}px ${SANS}`;
    subtitle = note.line ? wrapText(context, note.line, CONTENT_WIDTH) : [];
    context.font = `400 ${metrics.privateFontSize}px ${SANS}`;
    privateLines = note.note ? wrapText(context, note.note, CONTENT_WIDTH) : [];
    const candidate = layoutPostcardText(subtitle.length, privateLines.length, scale);
    if (candidate.height <= POSTCARD_MAX_HEIGHT) {
      layout = candidate;
      break;
    }
  }
  if (!layout) {
    artwork?.close();
    throw new Error("这张明信片的换行太多，一张图片放不下。旁注没有改动；请合并一些空行或换行后再试。");
  }
  const { headerStart, subtitleStart, dividerY, height } = layout;
  canvas.height = height;

  const paper = context.createLinearGradient(0, ART_HEIGHT, 0, height);
  paper.addColorStop(0, "#f7ebdc");
  paper.addColorStop(0.6, "#f1e2d0");
  paper.addColorStop(1, "#ead6c0");
  context.fillStyle = paper;
  context.fillRect(0, ART_HEIGHT, WIDTH, height - ART_HEIGHT);

  if (artwork) {
    const scale = Math.max(WIDTH / artwork.width, ART_HEIGHT / artwork.height);
    const sourceWidth = Math.min(artwork.width, WIDTH / scale);
    const sourceHeight = Math.min(artwork.height, ART_HEIGHT / scale);
    // A local, cover-style crop: horizontal centre, gently above vertical
    // centre for portraits so faces are not pushed into the paper.
    const sourceX = (artwork.width - sourceWidth) / 2;
    const sourceY = (artwork.height - sourceHeight) * 0.4;
    context.imageSmoothingEnabled = true;
    context.imageSmoothingQuality = "high";
    context.drawImage(artwork, sourceX, sourceY, sourceWidth, sourceHeight, 0, 0, WIDTH, ART_HEIGHT);
    artwork.close();
  } else {
    drawMonogram(context, note.workTitle);
  }

  const topShade = context.createLinearGradient(0, 0, 0, 190);
  topShade.addColorStop(0, "rgba(12, 7, 10, 0.47)");
  topShade.addColorStop(1, "rgba(12, 7, 10, 0)");
  context.fillStyle = topShade;
  context.fillRect(0, 0, WIDTH, 190);
  const bottomShade = context.createLinearGradient(0, ART_HEIGHT - 150, 0, ART_HEIGHT);
  bottomShade.addColorStop(0, "rgba(18, 9, 13, 0)");
  bottomShade.addColorStop(1, "rgba(18, 9, 13, 0.52)");
  context.fillStyle = bottomShade;
  context.fillRect(0, ART_HEIGHT - 150, WIDTH, 150);

  // Thin foil seam between picture and writing paper.
  context.fillStyle = "rgba(142, 87, 63, 0.72)";
  context.fillRect(0, ART_HEIGHT - 2, WIDTH, 2);
  context.fillStyle = "rgba(255, 248, 235, 0.5)";
  context.fillRect(0, ART_HEIGHT, WIDTH, 2);

  // Brand mark and date, kept on the picture so the writing paper stays calm.
  roundedRect(context, PAD, 43, 38, 38, 10);
  context.fillStyle = "rgba(255, 240, 222, 0.13)";
  context.fill();
  context.strokeStyle = "rgba(255, 232, 207, 0.43)";
  context.lineWidth = 1.2;
  context.stroke();
  context.fillStyle = "#fff3e4";
  context.font = `600 19px ${SERIF}`;
  context.textAlign = "center";
  context.textBaseline = "middle";
  context.fillText("幕", PAD + 19, 63);
  context.textAlign = "left";
  context.textBaseline = "alphabetic";
  context.fillStyle = "#fff3e6";
  context.font = `600 23px ${SERIF}`;
  context.fillText("幕间", PAD + 52, 70);
  context.fillStyle = "rgba(255, 226, 197, 0.78)";
  context.font = `400 15px ${SANS}`;
  context.fillText("留 声 旁 注", PAD + 121, 69);
  context.textAlign = "right";
  context.fillStyle = "rgba(255, 240, 224, 0.79)";
  context.font = `400 18px ${SANS}`;
  context.fillText(note.day, WIDTH - PAD, 69);
  context.textAlign = "left";

  // Writing paper: work / track on the left, time in a small wine-red seal.
  context.fillStyle = "#805247";
  context.font = `500 20px ${SANS}`;
  const source = fitText(context, `${note.workTitle}  ·  ${note.trackTitle}`, WIDTH - PAD * 2 - 166);
  context.fillText(source, PAD, headerStart);
  roundedRect(context, WIDTH - PAD - 124, headerStart - 32, 124, 43, 21.5);
  context.fillStyle = "#3e222c";
  context.fill();
  context.fillStyle = "#fff0df";
  context.textAlign = "center";
  context.font = `600 22px "Cascadia Mono", "Consolas", monospace`;
  context.fillText(formatTime(note.positionMs), WIDTH - PAD - 62, headerStart);
  context.textAlign = "left";

  context.fillStyle = "#35212a";
  context.font = `500 ${layout.subtitleFontSize}px ${SANS}`;
  subtitle.forEach((line, index) => {
    context.fillText(line, PAD, subtitleStart + 21 + index * layout.subtitleLineHeight);
  });

  context.strokeStyle = "rgba(127, 82, 70, 0.25)";
  context.lineWidth = 1.2;
  context.beginPath();
  context.moveTo(PAD, dividerY);
  context.lineTo(WIDTH - PAD, dividerY);
  context.stroke();
  context.fillStyle = "#a16f58";
  context.beginPath();
  context.arc(WIDTH / 2, dividerY, 3, 0, Math.PI * 2);
  context.fill();

  if (privateLines.length > 0) {
    context.fillStyle = "#96634f";
    context.font = `500 16px ${SANS}`;
    context.fillText("写 给 这 一 刻", PAD, dividerY + 38);
    context.fillStyle = "#3d2830";
    context.font = `400 ${layout.privateFontSize}px ${SANS}`;
    privateLines.forEach((line, index) => {
      context.fillText(line, PAD, dividerY + 92 + index * layout.privateLineHeight);
    });
  } else {
    context.fillStyle = "rgba(131, 89, 74, 0.48)";
    for (let index = -1; index <= 1; index += 1) {
      context.beginPath();
      context.arc(WIDTH / 2 + index * 18, dividerY + 46, 2.5, 0, Math.PI * 2);
      context.fill();
    }
  }

  // Quiet paper grain and an inner keyline give the static PNG a printed feel.
  context.strokeStyle = "rgba(128, 80, 65, 0.18)";
  context.lineWidth = 1;
  context.strokeRect(24.5, 24.5, WIDTH - 49, height - 49);
  return { width: WIDTH, height };
}

export async function postcardPng(canvas: HTMLCanvasElement): Promise<string> {
  const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/png"));
  if (!blob) throw new Error("明信片图片没能生成，请再试一次。");
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error("明信片图片没能读取，请再试一次。"));
    reader.onload = () => resolve(String(reader.result));
    reader.readAsDataURL(blob);
  });
}
