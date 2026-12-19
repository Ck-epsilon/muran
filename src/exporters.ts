import type { Annotation, JournalDay, JournalTrack } from "./types";
import { formatTime } from "./ui";

export function formatListening(milliseconds: number) {
  const millis = Math.max(0, Math.round(milliseconds));
  if (millis < 1000) return `${millis} 毫秒`;
  const whole = Math.round(millis / 1000);
  const hours = Math.floor(whole / 3600);
  const minutes = Math.floor((whole % 3600) / 60);
  const seconds = whole % 60;
  if (hours > 0) return `${hours} 小时 ${minutes} 分 ${seconds} 秒`;
  if (minutes > 0) return `${minutes} 分 ${seconds} 秒`;
  return `${seconds} 秒`;
}

function basename(path: string | null) {
  if (!path) return "";
  return path.split(/[\\/]/).pop() ?? path;
}

function dayTotal(tracks: JournalTrack[]) {
  return tracks.reduce((sum, entry) => sum + entry.listenedMs, 0);
}

function journalDays(journal: JournalDay[], notes: Annotation[]) {
  return [...journal]
    .sort((left, right) => right.date.localeCompare(left.date))
    .map((day) => ({
      date: day.date,
      totalListenedMs: dayTotal(day.tracks),
      tracks: day.tracks.map((entry) => ({
        ...entry,
        artworkName: basename(entry.artwork),
      })),
      notes: notes
        .filter((note) => note.day === day.date)
        .sort((left, right) => left.createdAtMs - right.createdAtMs),
    }));
}

export function journalToJson(journal: JournalDay[], notes: Annotation[], now = new Date()) {
  return JSON.stringify(
    {
      format: "muran-listening-journal",
      version: 1,
      exportedAt: now.toISOString(),
      note: "本机导出的聆听手账。artwork 是当时所听作品的本地插画路径。",
      days: journalDays(journal, notes),
    },
    null,
    2,
  );
}

function cell(text: string) {
  return text.replace(/\\/g, "\\\\").replace(/\|/g, "\\|").replace(/\r?\n/g, " ").trim();
}

function quote(text: string) {
  return text
    .split(/\r?\n/)
    .map((line) => `> ${line}`)
    .join("\n");
}

export function journalToMarkdown(journal: JournalDay[], notes: Annotation[], now = new Date()) {
  const days = journalDays(journal, notes);
  const lines = [
    "# 幕间 · 聆听手账",
    "",
    `本机导出，生成于 ${now.toLocaleString("zh-CN", { hour12: false })}。`,
    "",
    "只记录真正播放的时长；停位是导出前最后一次记录的位置。删除或导出手账不会改动已听标记。",
    "",
  ];
  if (days.length === 0) {
    lines.push("——还没有聆听记录——", "");
  }
  for (const day of days) {
    lines.push(`## ${day.date}`, "", `实际聆听 **${formatListening(day.totalListenedMs)}**。`, "");
    if (day.tracks.length > 0) {
      lines.push("| 作品 | 曲目 | 实际聆听 | 停位 | 插画 |", "| --- | --- | ---: | ---: | --- |");
      for (const track of day.tracks) {
        lines.push(
          `| ${cell(track.workTitle)} | ${cell(track.trackTitle)} | ${cell(formatListening(track.listenedMs))} | ${formatTime(track.positionMs)} | ${cell(track.artworkName || "—")} |`,
        );
      }
      lines.push("");
      const art = day.tracks.find((track) => track.artwork);
      if (art?.artwork) lines.push(`当日插画：${cell(basename(art.artwork))}（\`${art.artwork.replace(/`/g, "'")}\`）`, "");
    }
    if (day.notes.length > 0) {
      lines.push("### 这一天的旁注", "");
      for (const note of day.notes) {
        lines.push(`#### ${formatTime(note.positionMs)} · ${cell(note.trackTitle)}`, "");
        lines.push(`*${cell(note.workTitle)}*`, "");
        if (note.line) lines.push(quote(note.line), "");
        if (note.note) lines.push(quote(note.note), "");
        if (note.artwork) lines.push(`插画：${cell(basename(note.artwork))}`, "");
      }
    } else {
      lines.push("这一天没有留下旁注。", "");
    }
  }
  return `${lines.join("\n").trimEnd()}\n`;
}
