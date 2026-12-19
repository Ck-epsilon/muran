import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { journalToJson, journalToMarkdown, formatListening } from "./exporters";
import type { Annotation, JournalDay, Snapshot } from "./types";
import { JournalIcon, errorText, formatTime, titleGlyph } from "./ui";

function JournalArt({ artwork, title }: { artwork: string | null; title: string }) {
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [artwork]);
  return (
    <span className="journal-art">
      <i aria-hidden="true">{titleGlyph(title)}</i>
      {artwork && !failed && (
        <img src={convertFileSrc(artwork)} alt="" draggable={false} onError={() => setFailed(true)} />
      )}
    </span>
  );
}

export default function JournalPanel({
  journal,
  notes,
  onChanged,
}: {
  journal: JournalDay[];
  notes: Annotation[];
  onChanged: (snapshot: Snapshot) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [confirmDay, setConfirmDay] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);
  const days = [...journal].sort((left, right) => right.date.localeCompare(left.date));
  const total = journal.reduce(
    (sum, day) => sum + day.tracks.reduce((daySum, track) => daySum + track.listenedMs, 0),
    0,
  );

  useEffect(() => {
    if (!status) return;
    const timeout = window.setTimeout(() => setStatus(null), 4600);
    return () => window.clearTimeout(timeout);
  }, [status]);

  const mutate = async (command: string, args?: Record<string, unknown>, done?: string) => {
    if (busy) return;
    setBusy(true);
    try {
      const snapshot = await invoke<Snapshot>(command, args);
      onChanged(snapshot);
      setConfirmDay(null);
      setConfirmClear(false);
      if (done) setStatus(done);
    } catch (error) {
      setStatus(errorText(error));
    } finally {
      setBusy(false);
    }
  };

  const exportJournal = async (format: "md" | "json") => {
    if (busy) return;
    setBusy(true);
    try {
      const content = format === "md" ? journalToMarkdown(journal, notes) : journalToJson(journal, notes);
      const saved = await invoke<boolean>("export_journal", { format, content });
      setStatus(saved ? "手账已保存到你选择的位置。" : "已取消，没有写入文件。");
    } catch (error) {
      setStatus(errorText(error));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="moment-panel journal-panel">
      <section className="journal-ledger">
        <div>
          <p>本机聆听手账</p>
          <strong>{formatListening(total)}</strong>
          <small>{journal.length} 天 · {days.reduce((count, day) => count + day.tracks.length, 0)} 条曲目记录</small>
        </div>
        <JournalIcon size={31} />
      </section>
      <p className="journal-intro">只把引擎真正播放的时间记在这里：日期、作品、时长、最后停位，以及当天的插画与旁注。全部留在本机，没有上传或排行。</p>
      <div className="journal-tools">
        <button type="button" className="quiet-small" disabled={busy} onClick={() => void exportJournal("md")}>导出手账 · Markdown</button>
        <button type="button" className="quiet-small" disabled={busy} onClick={() => void exportJournal("json")}>导出全部 · JSON</button>
      </div>
      {status && <p className="panel-status" role="status">{status}</p>}

      {days.length === 0 ? (
        <div className="drawer-empty compact-empty">
          <JournalIcon size={34} />
          <strong>声音落了地，才会写下一页</strong>
          <p>按下播放后，真正听到的时间会自动留在这里。可以先听一会儿，再回来看看。没有排行，也没有人等你打卡。</p>
        </div>
      ) : (
        <div className="journal-days">
          {days.map((day) => {
            const dayTotal = day.tracks.reduce((sum, item) => sum + item.listenedMs, 0);
            const dayNotes = notes.filter((note) => note.day === day.date);
            return (
              <article className="journal-day" key={day.date}>
                <header>
                  <div><h3>{day.date}</h3><span>听了 {formatListening(dayTotal)}</span></div>
                  {confirmDay === day.date ? (
                    <span className="delete-confirm">
                      <button type="button" className="danger-text" disabled={busy} onClick={() => void mutate("delete_journal_day", { date: day.date }, "这一天的聆听记录已删除，已听标记没有改变。")}>确认删除</button>
                      <button type="button" onClick={() => setConfirmDay(null)}>取消</button>
                    </span>
                  ) : (
                    <button type="button" className="journal-delete" onClick={() => { setConfirmDay(day.date); setConfirmClear(false); }} aria-label={`删除 ${day.date} 的手账`}>删除这天</button>
                  )}
                </header>
                <div className="journal-track-list">
                  {day.tracks.map((track) => (
                    <div className="journal-track" key={`${track.workId}-${track.trackId}`}>
                      <JournalArt artwork={track.artwork} title={track.workTitle} />
                      <div>
                        <strong>{track.trackTitle}</strong>
                        <small>{track.workTitle}</small>
                      </div>
                      <div className="journal-track-facts">
                        <b>{formatListening(track.listenedMs)}</b>
                        <small>停在 {formatTime(track.positionMs)}</small>
                      </div>
                    </div>
                  ))}
                </div>
                {dayNotes.length > 0 && (
                  <div className="journal-day-notes">
                    <span>这一天留下的旁注</span>
                    {dayNotes.map((note) => (
                      <div key={note.id}>
                        <time>{formatTime(note.positionMs)}</time>
                        <p>{note.note || note.line || note.trackTitle}</p>
                      </div>
                    ))}
                  </div>
                )}
              </article>
            );
          })}
        </div>
      )}

      {days.length > 0 && (
        <section className="journal-clear">
          {confirmClear ? (
            <>
              <p>清空整本手账？这会删除 {days.length} 天的记录与汇总，作品、字幕、播放位置和已听标记都不会改变。</p>
              <div>
                <button type="button" className="danger-button" disabled={busy} onClick={() => void mutate("clear_journal", undefined, "手账已经清空，已听标记没有改变。")}>清空手账，但保留已听标记</button>
                <button type="button" className="quiet-small" onClick={() => setConfirmClear(false)}>取消</button>
              </div>
            </>
          ) : (
            <button type="button" className="journal-clear-trigger" onClick={() => { setConfirmClear(true); setConfirmDay(null); }}>清空整本手账…</button>
          )}
        </section>
      )}
      <p className="journal-privacy">手账、旁注与已听标记是分开保存的。删除手账只影响这些场次记录；导出手账也只写入你亲自选择的位置。</p>
    </div>
  );
}
