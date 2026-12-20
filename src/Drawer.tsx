import { convertFileSrc } from "@tauri-apps/api/core";
import { useEffect, useRef, useState, type CSSProperties, type KeyboardEvent } from "react";
import type { Annotation, DrawerTab, JournalDay, Library, Playback, Preferences, Snapshot, Tone, Track, Work } from "./types";
import { ChevronIcon, CloseIcon, FolderIcon, HeadphonesIcon, PictureIcon, RefreshIcon, titleGlyph } from "./ui";
import JournalPanel from "./JournalPanel";
import NotesPanel from "./NotesPanel";
import PreferencesPanel from "./PreferencesPanel";

function fileName(path: string) {
  return path.split(/[\\/]/).pop() ?? path;
}

function subtitleNote(track: Track) {
  switch (track.subtitleStatus) {
    case "loaded": return `有字幕 · ${track.subtitleName}`;
    case "empty": return "字幕为空";
    case "error": return "字幕无法读取";
    default: return "没有字幕";
  }
}

export default function Drawer({ initialTab, library, playback, currentWork, currentTrack, working, notes, journal, preferences, onSnapshot, onJumped, onSentence, onGlow, onRelief, onTone, onPostcard, onClose, onSelectTrack, onSelectWork, onSelectArt, onNudgeOffset, onResetOffset, onChooseSubtitle, onChoose, onRescan }: {
  initialTab: DrawerTab;
  library: Library;
  playback: Playback;
  currentWork: Work;
  currentTrack: Track;
  working: boolean;
  notes: Annotation[];
  journal: JournalDay[];
  preferences: Preferences;
  onSnapshot: (snapshot: Snapshot) => void;
  onJumped: (snapshot: Snapshot) => void;
  onSentence: (value: Preferences["sentence"]) => void;
  onGlow: (enabled: boolean, intensity: number) => void;
  onRelief: (enabled: boolean, depth: number) => void;
  onTone: (tone: Tone) => void;
  onPostcard: (note: Annotation) => void;
  onClose: () => void;
  onSelectTrack: (id: string) => void;
  onSelectWork: (id: string) => void;
  onSelectArt: (artwork: string) => void;
  onNudgeOffset: (deltaMs: number) => void;
  onResetOffset: () => void;
  onChooseSubtitle: () => void;
  onChoose: () => void;
  onRescan: () => void;
}) {
  const [tab, setTab] = useState<DrawerTab>(initialTab);
  const closeRef = useRef<HTMLButtonElement>(null);
  const asideRef = useRef<HTMLElement>(null);

  useEffect(() => {
    closeRef.current?.focus();
  }, []);

  const tabs: { id: DrawerTab; label: string; count?: number }[] = [
    { id: "tracks", label: "曲目", count: currentWork.tracks.length },
    { id: "art", label: "插画", count: currentWork.artworks.length },
    { id: "library", label: "馆藏", count: library.works.length },
    { id: "notes", label: "旁注", count: notes.length },
    { id: "journal", label: "手账", count: journal.length },
    { id: "preferences", label: "偏好" },
    { id: "help", label: "快捷键" },
  ];

  let eyebrow = "当前作品";
  let heading = currentWork.title;
  const currentState = playback.phase === "error" ? "未能播放" : playback.playing ? "正在播放" : "已暂停";
  if (tab === "art") {
    eyebrow = `${currentWork.title} · 插画`;
    heading = "选择主画面";
  } else if (tab === "library") {
    eyebrow = "离线收藏";
    heading = "全部作品";
  } else if (tab === "notes") {
    eyebrow = "留声旁注 · 只在本机";
    heading = "旁注架";
  } else if (tab === "journal") {
    eyebrow = "聆听手账 · 没有排行，也不上传";
    heading = "听过的，都算数";
  } else if (tab === "preferences") {
    eyebrow = "一句之间 · 随声呼吸 · 原声与调音";
    heading = "聆听偏好";
  } else if (tab === "help") {
    eyebrow = "幕间";
    heading = "快捷键";
  }

  const keepFocusInside = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key !== "Tab") return;
    const focusable = Array.from(asideRef.current?.querySelectorAll<HTMLElement>("button:not([disabled]), summary, [tabindex]:not([tabindex='-1'])") ?? []).filter((element) => element.offsetParent !== null);
    if (focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  return (
    <div className="drawer-layer">
      <div className="drawer-scrim" onPointerDown={onClose} aria-hidden="true" />
      <aside className="drawer" ref={asideRef} role="dialog" aria-modal="true" aria-labelledby="drawer-title" onKeyDown={keepFocusInside}>
        <header className="drawer-head">
          <div>
            <p className="drawer-eyebrow">{eyebrow}</p>
            <h2 id="drawer-title">{heading}</h2>
          </div>
          <button ref={closeRef} className="drawer-close" onClick={onClose} aria-label="收起侧栏"><CloseIcon size={18} /><span>收起</span></button>
        </header>

        <div className="drawer-tabs" role="tablist" aria-label="幕间面板">
          {tabs.map((item) => (
            <button
              key={item.id}
              id={`drawer-tab-${item.id}`}
              role="tab"
              aria-selected={tab === item.id}
              aria-controls={`drawer-panel-${item.id}`}
              tabIndex={tab === item.id ? 0 : -1}
              className={tab === item.id ? "active" : ""}
              onClick={() => setTab(item.id)}
              onKeyDown={(event) => {
                if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
                event.preventDefault();
                const index = tabs.findIndex((candidate) => candidate.id === tab);
                const next = tabs[(index + (event.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length];
                setTab(next.id);
                window.requestAnimationFrame(() => document.getElementById(`drawer-tab-${next.id}`)?.focus());
              }}
            >
              <span>{item.label}</span>{item.count !== undefined && <i>{String(item.count).padStart(2, "0")}</i>}
            </button>
          ))}
        </div>

        <div className="drawer-scroll">
          {tab === "tracks" && (
            <div role="tabpanel" id="drawer-panel-tracks" aria-labelledby="drawer-tab-tracks">
              <div className="track-list">
                {currentWork.tracks.map((track, index) => {
                  const current = track.id === currentTrack.id;
                  return (
                    <button key={track.id} className={`track-row ${current ? "current" : ""}`} onClick={() => onSelectTrack(track.id)} aria-current={current ? "true" : undefined}>
                      <span className="track-number">{String(index + 1).padStart(2, "0")}</span>
                      <span className="track-copy">
                        <strong>{track.title}</strong>
                        <small>{subtitleNote(track)}</small>
                      </span>
                      <span className="track-state">{current ? currentState : track.played ? "听过" : ""}</span>
                      {current && playback.playing && <span className="playing-bars" aria-hidden="true"><i /><i /><i /></span>}
                    </button>
                  );
                })}
              </div>
              {currentTrack.subtitleName ? (
                <section className="sync-card" aria-label="字幕同步">
                  <div className="sync-card-head">
                    <div>
                      <span className="sync-eyebrow">字幕同步</span>
                      <strong>{currentTrack.offsetMs === 0 ? "正好" : currentTrack.offsetMs > 0 ? `字幕延后 ${(currentTrack.offsetMs / 1000).toFixed(1)} 秒` : `字幕提前 ${(-currentTrack.offsetMs / 1000).toFixed(1)} 秒`}</strong>
                    </div>
                    <small title={currentTrack.subtitleName}>{currentTrack.subtitleName}</small>
                  </div>
                  {currentTrack.subtitleStatus === "loaded" ? (
                    <>
                      <div className="sync-actions">
                        <button onClick={() => onNudgeOffset(-500)}>字幕提前 0.5 秒</button>
                        <button onClick={onResetOffset} disabled={currentTrack.offsetMs === 0}>恢复正好</button>
                        <button onClick={() => onNudgeOffset(500)}>字幕延后 0.5 秒</button>
                      </div>
                    </>
                  ) : (
                    <p className="sync-warning">{currentTrack.subtitleStatus === "empty" ? "这份字幕没有读到带时间的句子。它可能为空，或时间轴无法识别；换一份字幕即可。" : currentTrack.subtitleError ?? "这份字幕暂时无法读取。可以另选一份字幕。"}</p>
                  )}
                  <div className="sync-choose"><button onClick={onChooseSubtitle}>选择其他字幕…</button></div>
                </section>
              ) : (
                <>
                  <div className="drawer-tip">
                    <HeadphonesIcon size={19} />
                    <p>把与音频同名的字幕放在旁边，重新扫描就会自动配对。支持 SRT、VTT、ASS、LRC 和 SBV。</p>
                  </div>
                  <div className="sync-choose"><button onClick={onChooseSubtitle}>手动选择字幕…</button></div>
                </>
              )}
            </div>
          )}

          {tab === "art" && (
            <div role="tabpanel" id="drawer-panel-art" aria-labelledby="drawer-tab-art">
              {currentWork.artworks.length > 0 ? (
                <>
                  <div className="art-grid">
                    {currentWork.artworks.map((artwork, index) => {
                      const active = artwork === currentWork.selectedArt;
                      return (
                        <button key={artwork} className={`art-tile ${active ? "active" : ""}`} onClick={() => onSelectArt(artwork)} aria-pressed={active} title={fileName(artwork)}>
                          <span className="art-thumb"><img src={convertFileSrc(artwork)} alt="" loading="lazy" draggable={false} /></span>
                          <span className="art-tile-copy"><strong>{fileName(artwork)}</strong><small>{active ? "当前主画面" : `插画 ${String(index + 1).padStart(2, "0")}`}</small></span>
                        </button>
                      );
                    })}
                  </div>
                </>
              ) : (
                <div className="drawer-empty">
                  <PictureIcon size={34} />
                  <strong>还没有插画</strong>
                  <p>把 PNG、JPG、WebP、BMP 或 GIF 放进作品目录，再重新扫描。</p>
                </div>
              )}
              <section className={`relief-settings ${preferences.reliefEnabled ? "" : "is-off"}`} aria-labelledby="relief-settings-title">
                <div className="relief-settings-head">
                  <div>
                    <p>立体画片 · 只在本机计算</p>
                    <h3 id="relief-settings-title">让整幅画，随光起伏</h3>
                  </div>
                  <label className="switch">
                    <input
                      type="checkbox"
                      checked={preferences.reliefEnabled}
                      aria-label="立体画片"
                      onChange={(event) => onRelief(event.currentTarget.checked, preferences.reliefDepth)}
                    />
                    <span aria-hidden="true"><i /></span>
                  </label>
                </div>
                <p className="relief-settings-copy">把鼠标滑过主画面：光向指针聚来，近处的表面与一小圈暖晕跟着收拢；移开后会缓缓归位。起伏从画面本身的明暗里算出来，不联网，也不需要手动抠图。</p>
                <label className={`pref-range relief-range ${preferences.reliefEnabled ? "" : "is-disabled"}`}>
                  <span><b>画片起伏</b><output>{Math.round(preferences.reliefDepth)}</output></span>
                  <input
                    type="range"
                    min={0}
                    max={100}
                    step={1}
                    value={preferences.reliefDepth}
                    style={{ "--fill": `${preferences.reliefDepth}%` } as CSSProperties}
                    disabled={!preferences.reliefEnabled}
                    aria-label="画片起伏"
                    onChange={(event) => onRelief(preferences.reliefEnabled, Number(event.currentTarget.value))}
                  />
                </label>
                <p className="pref-foot">关闭立体，或把起伏调到 0，就回到原画；GIF、动画 WebP 与 APNG 保留原画播放。换一张画时会保留这个偏好。开启系统“减少动画”后，移到即应，不作缓动；首次计算整幅画需要一小会儿。</p>
              </section>
            </div>
          )}

          {tab === "library" && (
            <div role="tabpanel" id="drawer-panel-library" aria-labelledby="drawer-tab-library">
              <div className="work-list">
                {library.works.map((work) => {
                  const active = work.id === currentWork.id;
                  const art = work.selectedArt ?? work.artworks[0];
                  const first = titleGlyph(work.title);
                  return (
                    <button key={work.id} className={`work-row ${active ? "active" : ""}`} onClick={() => onSelectWork(work.id)} aria-current={active ? "true" : undefined} title={work.title}>
                      <span className="work-thumb">
                        <i>{first}</i>
                        {art && <img src={convertFileSrc(art)} alt="" loading="lazy" draggable={false} onError={(event) => { event.currentTarget.style.display = "none"; }} />}
                      </span>
                      <span className="work-copy">
                        <strong>{work.title}</strong>
                        <small>{work.tracks.length} 首{active ? (playback.phase === "error" ? " · 未能播放" : playback.playing ? " · 正在聆听" : " · 已暂停") : ""}</small>
                      </span>
                      <ChevronIcon size={17} />
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {tab === "notes" && (
            <div role="tabpanel" id="drawer-panel-notes" aria-labelledby="drawer-tab-notes">
              <NotesPanel
                notes={notes}
                playback={playback}
                onChanged={onSnapshot}
                onJumped={onJumped}
                onPostcard={onPostcard}
              />
            </div>
          )}

          {tab === "journal" && (
            <div role="tabpanel" id="drawer-panel-journal" aria-labelledby="drawer-tab-journal">
              <JournalPanel journal={journal} notes={notes} onChanged={onSnapshot} />
            </div>
          )}

          {tab === "preferences" && (
            <div role="tabpanel" id="drawer-panel-preferences" aria-labelledby="drawer-tab-preferences">
              <PreferencesPanel
                preferences={preferences}
                tone={playback.tone}
                onSentence={onSentence}
                onGlow={onGlow}
                onTone={onTone}
              />
            </div>
          )}

          {tab === "help" && (
            <div role="tabpanel" id="drawer-panel-help" aria-labelledby="drawer-tab-help" className="help-panel">
              <section>
                <h3>听</h3>
                <dl>
                  <div><dt><kbd>空格</kbd></dt><dd>播放 / 暂停</dd></div>
                  <div><dt><kbd>←</kbd><kbd>→</kbd></dt><dd>后退 / 前进 5 秒</dd></div>
                  <div><dt><kbd>Home</kbd><kbd>End</kbd></dt><dd>回到开头 / 到结尾前 1.2 秒</dd></div>
                  <div><dt><kbd>R</kbd></dt><dd>从头播放</dd></div>
                  <div><dt><kbd>PageUp</kbd><kbd>PageDown</kbd></dt><dd>上一首 / 下一首</dd></div>
                  <div><dt><kbd>1</kbd>–<kbd>9</kbd><kbd>0</kbd></dt><dd>当前作品第 1–10 首</dd></div>
                  <div><dt><kbd>[</kbd><kbd>]</kbd></dt><dd>上一部 / 下一部作品</dd></div>
                </dl>
              </section>
              <section>
                <h3>声音</h3>
                <dl>
                  <div><dt><kbd>↑</kbd><kbd>↓</kbd></dt><dd>音量加 / 减 5%</dd></div>
                  <div><dt><kbd>M</kbd></dt><dd>静音 / 恢复</dd></div>
                  <div><dt><kbd>E</kbd></dt><dd>原声 ↔ 调音切换</dd></div>
                </dl>
              </section>
              <section>
                <h3>字幕</h3>
                <dl>
                  <div><dt><kbd>,</kbd><kbd>.</kbd></dt><dd>提前 / 延后 0.1 秒</dd></div>
                  <div><dt><kbd>Shift</kbd> + <kbd>,</kbd> <kbd>.</kbd></dt><dd>微调 0.02 秒</dd></div>
                  <div><dt><kbd>Backspace</kbd></dt><dd>恢复字幕正好</dd></div>
                  <div><dt><kbd>V</kbd></dt><dd>为当前曲目选择字幕</dd></div>
                  <div><dt><kbd>S</kbd></dt><dd>循环 / 取消循环当前这一句</dd></div>
                  <div><dt><kbd>Shift</kbd> + <kbd>PageUp</kbd> <kbd>PageDown</kbd></dt><dd>上一句 / 下一句（不移到上一首 / 下一首）</dd></div>
                </dl>
              </section>
              <section>
                <h3>窗口与面板</h3>
                <dl>
                  <div><dt><kbd>T</kbd></dt><dd>主窗口置顶 / 取消</dd></div>
                  <div><dt><kbd>B</kbd></dt><dd>进入悬浮字幕</dd></div>
                  <div><dt><kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>B</kbd></dt><dd>从悬浮字幕回到幕间</dd></div>
                  <div><dt><kbd>右上角 ×</kbd></dt><dd>选择窗台、托盘、彻底关闭，或取消</dd></div>
                  <div><dt><kbd>F5</kbd></dt><dd>重新扫描当前文件夹</dd></div>
                  <div><dt><kbd>Esc</kbd></dt><dd>收起面板</dd></div>
                  <div><dt><kbd>L</kbd><kbd>C</kbd><kbd>O</kbd><kbd>H</kbd></dt><dd>曲目 / 插画 / 馆藏 / 快捷键</dd></div>
                </dl>
              </section>
              <p className="help-foot">不记快捷键也可以。移动鼠标，悬停图标就能看到名称和快捷键。</p>
            </div>
          )}
        </div>

        <footer className="drawer-foot">
          <div className="drawer-actions">
            <button className="folder-action" onClick={onChoose} disabled={working}><FolderIcon size={17} /><span>{working ? "正在打开…" : "更换文件夹…"}</span></button>
            <button className="rescan-action" onClick={onRescan} disabled={working} title="重新读取文件夹中的音频、插画和字幕（F5）"><RefreshIcon size={16} /><span>{working ? "正在读取…" : "重新扫描"}</span></button>
          </div>
          <p className="root-path" title={library.root}><span>当前文件夹</span><b>{library.root}</b></p>
        </footer>
      </aside>
    </div>
  );
}
