import { useEffect, useRef, useState, type CSSProperties } from "react";
import type { Preferences, Tone } from "./types";
import { ToneIcon } from "./ui";

const TONES: { id: Tone; name: string; kicker: string; detail: string }[] = [
  {
    id: "original",
    name: "原声",
    kicker: "直通",
    detail: "不改变音色，直接聆听你的文件。",
  },
  {
    id: "tuned",
    name: "调音",
    kicker: "更近耳的声音",
    detail:
      "为轻声与细小的动静重新调校：保留左右空间，收拢低频隆隆声，轻提气声与空气感，压低齿音，再轻托低语、收住突发。安静的空间细节不被当作噪声抹去。",
  },
];

export default function PreferencesPanel({
  preferences,
  tone,
  onAutoOrganize,
  onSentence,
  onGlow,
  onTone,
}: {
  preferences: Preferences;
  tone: Tone;
  onAutoOrganize: (enabled: boolean) => void;
  onSentence: (value: Preferences["sentence"]) => void;
  onGlow: (enabled: boolean, intensity: number) => void;
  onTone: (tone: Tone) => void;
  }) {
  const [sentence, setSentence] = useState(preferences.sentence);
  const sentenceRef = useRef(preferences.sentence);
  useEffect(() => {
    sentenceRef.current = preferences.sentence;
    setSentence(preferences.sentence);
  }, [preferences.sentence]);

  const changeSentence = (patch: Partial<Preferences["sentence"]>) => {
    // Consecutive slider events can arrive before React commits the previous
    // optimistic value. Keep the latest draft synchronously so one control's
    // update can never roll back another control with a stale closure.
    const next = { ...sentenceRef.current, ...patch };
    sentenceRef.current = next;
    setSentence(next);
    onSentence(next);
  };

  const seconds = (milliseconds: number) => `${(milliseconds / 1000).toFixed(2)} 秒`;
  const percent = Math.round(preferences.glowIntensity * 100);
  const fill = (value: number, min: number, max: number) =>
    ({ "--fill": `${Math.min(100, Math.max(0, ((value - min) / (max - min)) * 100))}%` } as CSSProperties);

  return (
    <div className="moment-panel preferences-panel">
      <section className="pref-section organize-pref" aria-labelledby="pref-organize-title">
        <div className="pref-heading">
          <div>
            <p>收件归档</p>
            <h3 id="pref-organize-title">自动整理收件文件夹</h3>
          </div>
          <label className="switch">
            <input
              type="checkbox"
              checked={preferences.autoOrganize}
              aria-label="自动整理收件文件夹"
              aria-describedby="pref-organize-state"
              onChange={(event) => onAutoOrganize(event.currentTarget.checked)}
            />
            <span aria-hidden="true"><i /></span>
          </label>
        </div>
        <p className="pref-intro" id="pref-organize-state" role="status">
          {preferences.autoOrganize
            ? "已开启。新收好的作品会按「音频 / 封面 / 字幕 / 资料」放入对应文件夹。"
            : "已关闭。新收好的作品会把所选文件直接平铺在一个作品文件夹里，保留清理后的原文件名；重名时自动加序号。"}
        </p>
        <p className="pref-foot">无论开关如何，所选音频、插画、字幕和资料都会完整收齐、校验通过后才入馆。只影响之后新建的收件，已经收好的作品和正在进行的收件都不会移动或改名。</p>
      </section>

      <section className="pref-section" aria-labelledby="pref-between-title">
        <div className="pref-heading">
          <div>
            <p>一句之间</p>
            <h3 id="pref-between-title">让一句话，慢慢停留</h3>
          </div>
          <span className="pref-glyph" aria-hidden="true">句</span>
        </div>
        <p className="pref-intro">
          点主画面的字幕或按 <kbd>S</kbd>，循环当前这一句。前后缓冲把气口和尾音一起留下；遍数用尽后自动前往下一句。
        </p>
        <div className="pref-range-list">
          <label className="pref-range">
            <span><b>句前缓冲</b><output>{seconds(sentence.beforeMs)}</output></span>
            <input
              type="range"
              min={0}
              max={2000}
              step={50}
              value={sentence.beforeMs}
              style={fill(sentence.beforeMs, 0, 2000)}
              aria-label="句前缓冲"
              onChange={(event) => changeSentence({ beforeMs: Number(event.currentTarget.value) })}
            />
          </label>
          <label className="pref-range">
            <span><b>句后缓冲</b><output>{seconds(sentence.afterMs)}</output></span>
            <input
              type="range"
              min={0}
              max={3000}
              step={50}
              value={sentence.afterMs}
              style={fill(sentence.afterMs, 0, 3000)}
              aria-label="句后缓冲"
              onChange={(event) => changeSentence({ afterMs: Number(event.currentTarget.value) })}
            />
          </label>
          <label className="pref-range">
            <span><b>遍间停顿</b><output>{seconds(sentence.pauseMs)}</output></span>
            <input
              type="range"
              min={0}
              max={3000}
              step={50}
              value={sentence.pauseMs}
              style={fill(sentence.pauseMs, 0, 3000)}
              aria-label="遍间停顿"
              onChange={(event) => changeSentence({ pauseMs: Number(event.currentTarget.value) })}
            />
          </label>
        </div>
        <label className="pref-select">
          <span><b>每句遍数</b><small>数完后自动进入下一句</small></span>
          <select
            value={sentence.repeats}
            aria-label="每句遍数"
            onChange={(event) => changeSentence({ repeats: Number(event.currentTarget.value) })}
          >
            {Array.from({ length: 20 }, (_, index) => index + 1).map((number) => (
              <option key={number} value={number}>{number} 遍</option>
            ))}
          </select>
        </label>
        <p className="pref-foot">循环中调整缓冲，会从新的边界重听这一句；调整字幕偏移时，边界也会跟着移动。手拖动进度则会退出循环。</p>
      </section>

      <section className="pref-section" aria-labelledby="pref-glow-title">
        <div className="pref-heading">
          <div>
            <p>随声呼吸</p>
            <h3 id="pref-glow-title">画，跟着声音轻轻明暗</h3>
          </div>
          <label className="switch">
            <input
              type="checkbox"
              checked={preferences.glowEnabled}
              aria-label="随声呼吸"
              onChange={(event) => onGlow(event.currentTarget.checked, preferences.glowIntensity)}
            />
            <span aria-hidden="true"><i /></span>
          </label>
        </div>
        <p className="pref-intro">
          微光来自实际送往声音输出的采样包络，已经包含音量和静音的影响。它不会打开麦克风，也不读取你的房间声音。
        </p>
        <label className={`pref-range glow-range ${preferences.glowEnabled ? "" : "is-disabled"}`}>
          <span><b>呼吸浓淡</b><output>{percent}%</output></span>
          <input
            type="range"
            min={0}
            max={100}
            step={1}
            value={percent}
            style={fill(percent, 0, 100)}
            disabled={!preferences.glowEnabled}
            aria-label="呼吸浓淡"
            onChange={(event) => onGlow(preferences.glowEnabled, Number(event.currentTarget.value) / 100)}
          />
        </label>
        <p className="pref-foot">关闭后彻底静止。系统开启“减少动画”时，光不再起伏，只保留固定的柔和亮度；暂停或遍间停顿时也会自然暗下来。</p>
      </section>

      <section className="pref-section" aria-labelledby="pref-tone-title">
        <div className="pref-heading">
          <div>
            <p>声音</p>
            <h3 id="pref-tone-title">原声，或调音</h3>
          </div>
          <ToneIcon size={25} />
        </div>
        <div className="tone-cards" role="radiogroup" aria-labelledby="pref-tone-title">
          {TONES.map((item) => (
            <button
              key={item.id}
              type="button"
              role="radio"
              aria-checked={tone === item.id}
              className={`tone-card ${tone === item.id ? "active" : ""}`}
              onClick={() => onTone(item.id)}
            >
              <span className="tone-radio" aria-hidden="true"><i /></span>
              <span className="tone-card-copy">
                <span><strong>{item.name}</strong><small>{item.kicker}</small></span>
                <em>{item.detail}</em>
              </span>
            </button>
          ))}
        </div>
        <p className="pref-foot">切换不中断播放。调音以合成信号做过客观测量，不代表真人听感认证，也不替代你自己的耳朵。</p>
      </section>
    </div>
  );
}
