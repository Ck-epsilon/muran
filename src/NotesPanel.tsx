import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import type { Annotation, Playback, Snapshot } from "./types";
import { BookmarkIcon, PlayIcon, errorText, formatTime, titleGlyph } from "./ui";

function NoteArtwork({ note }: { note: Annotation }) {
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [note.artwork]);
  if (!note.artwork || failed) {
    return <span className="note-art-fallback" aria-hidden="true">{titleGlyph(note.workTitle)}</span>;
  }
  return (
    <img
      src={convertFileSrc(note.artwork)}
      alt={`${note.workTitle} 的插画局部`}
      draggable={false}
      onError={() => setFailed(true)}
    />
  );
}

export default function NotesPanel({
  notes,
  playback,
  onChanged,
  onJumped,
  onPostcard,
}: {
  notes: Annotation[];
  playback: Playback;
  onChanged: (snapshot: Snapshot) => void;
  onJumped: (snapshot: Snapshot) => void;
  onPostcard: (note: Annotation) => void;
}) {
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const [editText, setEditText] = useState("");
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const line = playback.caption?.lines.join("\n") ?? "";
  const canBookmark = playback.phase !== "empty" && Boolean(playback.trackId);

  useEffect(() => {
    if (!status) return;
    const timeout = window.setTimeout(() => setStatus(null), 4200);
    return () => window.clearTimeout(timeout);
  }, [status]);

  const add = async () => {
    if (busy || !canBookmark) return;
    setBusy(true);
    try {
      const snapshot = await invoke<Snapshot>("add_note", { text: draft });
      onChanged(snapshot);
      setDraft("");
      setStatus(draft.trim() ? "这一念，已经收进旁注架。" : "这一刻，已经夹好书签。");
    } catch (error) {
      setStatus(errorText(error));
    } finally {
      setBusy(false);
    }
  };

  const saveEdit = async (id: string) => {
    if (busy) return;
    setBusy(true);
    try {
      const snapshot = await invoke<Snapshot>("update_note", { id, text: editText });
      onChanged(snapshot);
      setEditing(null);
      setStatus("旁注已经改好。");
    } catch (error) {
      setStatus(errorText(error));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (id: string) => {
    if (busy) return;
    setBusy(true);
    try {
      const snapshot = await invoke<Snapshot>("delete_note", { id });
      onChanged(snapshot);
      setConfirmDelete(null);
      if (editing === id) setEditing(null);
      setStatus("这张旁注已从本机删除。");
    } catch (error) {
      setStatus(errorText(error));
    } finally {
      setBusy(false);
    }
  };

  const jump = async (id: string) => {
    if (busy) return;
    setBusy(true);
    try {
      const snapshot = await invoke<Snapshot>("jump_to_note", { id });
      onJumped(snapshot);
    } catch (error) {
      setStatus(errorText(error));
      setBusy(false);
    }
  };

  return (
    <div className="moment-panel notes-panel">
      <section className="bookmark-composer" aria-label="留在此刻">
        <div className="composer-now">
          <span className="composer-mark" aria-hidden="true"><BookmarkIcon size={18} /></span>
          <div>
            <p>{playback.title || "等待声音"}</p>
            <time>{formatTime(playback.positionMs)} · {playback.playing ? "正在播放" : "已暂停"}</time>
          </div>
        </div>
        <blockquote className="composer-line">{line || "这一刻没有字幕，仍可以只留一个时间和画面。"}</blockquote>
        <label htmlFor="bookmark-note">想留给以后的自己（可不填）</label>
        <textarea
          id="bookmark-note"
          value={draft}
          maxLength={800}
          rows={3}
          placeholder="此刻的声音，让你想到……"
          onChange={(event) => setDraft(event.currentTarget.value)}
          onKeyDown={(event) => {
            if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
              event.preventDefault();
              void add();
            }
          }}
        />
        <div className="composer-foot">
          <small>旁注只存在这台电脑上，不随更新上传，也不会公开。</small>
          <button type="button" className="solid-small" onClick={() => void add()} disabled={busy || !canBookmark}>
            {draft.trim() ? "留在旁注架" : "夹一张书签"}
          </button>
        </div>
        {status && <p className="panel-status" role="status">{status}</p>}
      </section>

      <div className="shelf-heading">
        <span>旁注架</span>
        <i>{notes.length} 张</i>
      </div>
      {notes.length === 0 ? (
        <div className="drawer-empty compact-empty">
          <BookmarkIcon size={31} />
          <strong>第一张书签，留给此刻</strong>
          <p>不用写些什么。留下的字幕、时间与插画，会替你记住这一刻。</p>
        </div>
      ) : (
        <div className="note-shelf">
          {[...notes].reverse().map((note) => (
            <article className="note-card" key={note.id}>
              <div className="note-card-art"><NoteArtwork note={note} /><span className="note-card-shade" /></div>
              <div className="note-card-body">
                <div className="note-card-meta">
                  <span>{note.day}</span>
                  <time>{formatTime(note.positionMs)}</time>
                </div>
                <strong className="note-card-track">{note.trackTitle}</strong>
                <small className="note-card-work">{note.workTitle}</small>
                {note.line && <blockquote>{note.line}</blockquote>}
                {note.note ? (
                  editing === note.id ? (
                    <textarea
                      className="note-edit"
                      value={editText}
                      maxLength={800}
                      rows={4}
                      aria-label="编辑旁注文字"
                      onChange={(event) => setEditText(event.currentTarget.value)}
                    />
                  ) : (
                    <p className="note-card-note">{note.note}</p>
                  )
                ) : editing === note.id ? (
                  <textarea
                    className="note-edit"
                    value={editText}
                    maxLength={800}
                    rows={3}
                    placeholder="添一句只给自己看的话"
                    aria-label="编辑旁注文字"
                    onChange={(event) => setEditText(event.currentTarget.value)}
                  />
                ) : null}
                <div className="note-card-actions">
                  <button type="button" className="note-jump" onClick={() => void jump(note.id)} disabled={busy}>
                    <PlayIcon size={13} /> 回到这里
                  </button>
                  {editing === note.id ? (
                    <>
                      <button type="button" onClick={() => void saveEdit(note.id)} disabled={busy}>保存</button>
                      <button type="button" onClick={() => setEditing(null)}>取消</button>
                    </>
                  ) : (
                    <>
                      <button type="button" onClick={() => onPostcard(note)} title="把这张旁注做成 PNG 明信片">明信片</button>
                      <button type="button" onClick={() => { setEditing(note.id); setEditText(note.note); setConfirmDelete(null); }}>编辑</button>
                      {confirmDelete === note.id ? (
                        <button type="button" className="danger-text" onClick={() => void remove(note.id)} disabled={busy}>确认删除</button>
                      ) : (
                        <button type="button" onClick={() => setConfirmDelete(note.id)} aria-label={`删除旁注：${note.trackTitle} ${formatTime(note.positionMs)}`}>删除</button>
                      )}
                    </>
                  )}
                </div>
              </div>
            </article>
          ))}
        </div>
      )}
    </div>
  );
}
