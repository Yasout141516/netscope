import { useState } from 'react';
import type { BandView } from '../ipc/wifi';
import { chartMax } from '../screens/wifiFormat';
import styles from './ChannelChart.module.css';

/** Share of the plot height the tallest axis value takes, leaving headroom for the tooltip. */
const FILL = 85;

/** Stacked bars of networks per channel: yours, then neighbours. Plain elements, no chart library. */
export function ChannelChart({ view, bandLabel }: { view: BandView; bandLabel: string }) {
  const [hot, setHot] = useState<number | null>(null);
  const max = chartMax(Math.max(0, ...view.bars.map((b) => b.yours + b.others)));
  const at = (n: number) => `${(n / max) * FILL}%`;
  const tipped = hot === null ? undefined : view.bars[hot];
  const ticks = [
    { value: max, bottom: FILL },
    { value: max / 2, bottom: FILL / 2 },
    { value: 0, bottom: 0 },
  ];
  const tipLeft = hot === null ? 0 : Math.min(88, Math.max(12, ((hot + 0.5) / view.bars.length) * 100));

  return (
    <section className={styles.chart} aria-label="Channel crowding">
      <div className={styles.head}>
        <h2 className={styles.h2}>Networks per channel · {bandLabel}</h2>
        <div className={styles.legend}>
          <span>
            <span className={`${styles.swatch} ${styles.mine}`} />
            Your network
          </span>
          <span>
            <span className={`${styles.swatch} ${styles.others}`} />
            Neighbours
          </span>
        </div>
      </div>
      <div className={styles.body}>
        <div className={`${styles.axis} mono`} aria-hidden="true">
          {ticks.map((t) => (
            <span key={t.bottom} style={{ bottom: t.bottom === 0 ? 0 : `${t.bottom}%` }}>
              {t.value}
            </span>
          ))}
        </div>
        <div className={styles.main}>
          <div className={styles.plot} onMouseLeave={() => setHot(null)}>
            {ticks.slice(0, 2).map((t) => (
              <div key={t.bottom} className={styles.grid} style={{ bottom: `${t.bottom}%` }} />
            ))}
            <div className={styles.cols}>
              {view.bars.map((b, i) => (
                <div
                  key={b.channel}
                  role="img"
                  tabIndex={0}
                  aria-label={`Channel ${b.channel}: ${b.yours + b.others} networks, ${b.yours} yours`}
                  className={i === hot ? `${styles.col} ${styles.hot}` : styles.col}
                  onMouseEnter={() => setHot(i)}
                  onFocus={() => setHot(i)}
                  onBlur={() => setHot(null)}
                >
                  {b.yours > 0 && <div className={`${styles.seg} ${styles.mine}`} style={{ height: at(b.yours) }} />}
                  {b.others > 0 && <div className={`${styles.seg} ${styles.others}`} style={{ height: at(b.others) }} />}
                </div>
              ))}
            </div>
            {tipped && (
              <div role="tooltip" className={`${styles.tip} mono`} style={{ left: `${tipLeft}%` }}>
                <div>
                  ch {tipped.channel} · {tipped.yours + tipped.others} networks
                </div>
                <div className={styles.tipMine}>you {tipped.yours}</div>
                <div className={styles.tipOthers}>neighbours {tipped.others}</div>
              </div>
            )}
          </div>
          <div className={styles.labels} aria-hidden="true">
            {view.bars.map((b) => {
              const tag = b.channel === view.your_channel ? 'You' : b.channel === view.best_channel ? 'Best' : '';
              return (
                <div key={b.channel} className={styles.label}>
                  <div className={`${styles.ch} mono`}>{b.channel}</div>
                  <div className={`${styles.tag} ${tag === 'You' ? styles.you : styles.best}`}>{tag}</div>
                </div>
              );
            })}
          </div>
        </div>
      </div>
    </section>
  );
}
