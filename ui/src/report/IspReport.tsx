import type { IspReport as IspReportData } from '../ipc/bindings';
import { latencyWords, lengthWords, reportClock, reportDate, reportDay } from './format';
import styles from './Report.module.css';

const dash = '\u2013';

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div className={styles.stat}>
      <div className={styles.statLabel}>{label}</div>
      <div className={styles.statValue}>{value}</div>
    </div>
  );
}

/** The ISP complaint on an A4 page, always in Paper. Wording comes from Rust; `left_out` is never shown. */
export function IspReport({ report }: { report: IspReportData }) {
  const { meta } = report;
  const tz = meta.tz_offset_min;
  const tally = (t: { count: number; minutes: number }) => `${t.count} \u00b7 ${t.minutes} min`;

  return (
    <article className={styles.paper} data-theme="paper" data-preview="paper">
      <div className={styles.top}>
        <div>
          <div className={styles.eyebrow}>NetScope report</div>
          <h1 className={styles.title}>
            Internet service complaint: {reportDay(meta.from_ms, tz)}
            {dash}
            {reportDay(meta.to_ms, tz)}
          </h1>
        </div>
        <div className={styles.meta}>
          <p>{meta.provider?.trim() || 'your provider'}</p>
          <p>{meta.network_label}</p>
          <p>Generated {reportDate(meta.generated_ms, tz)}</p>
          <p>Customer: [YOUR NAME]</p>
          <p>Account: [ACCOUNT NO.]</p>
        </div>
      </div>

      <div className={styles.stats}>
        <Stat label="Outages" value={tally(report.outages)} />
        <Stat label="Slow periods" value={tally(report.slow)} />
        <Stat label="Evening latency (p95)" value={latencyWords(meta.evening_p95_ms)} />
        <Stat label="Daytime latency (p95)" value={latencyWords(meta.daytime_p95_ms)} />
      </div>

      {report.little_data ? <p className={styles.warn}>{report.little_data}</p> : null}
      <p className={styles.summary}>{report.summary}</p>

      {report.incidents.length > 0 ? (
        <table className={styles.table}>
          <thead>
            <tr>
              <th scope="col">When</th>
              <th scope="col">Length</th>
              <th scope="col">Status</th>
              <th scope="col">What was measured</th>
              <th scope="col">Cause</th>
            </tr>
          </thead>
          <tbody>
            {report.incidents.map((i) => (
              <tr key={i.id}>
                <td className={styles.mono}>
                  {reportDay(i.start_ms, tz)} {reportClock(i.start_ms, tz)}
                  {dash}
                  {reportClock(i.end_ms, tz)}
                </td>
                <td className={styles.mono}>{lengthWords(i.start_ms, i.end_ms)}</td>
                <td className={i.outage ? styles.outage : styles.slow}>{i.outage ? 'Outage' : 'Slow'}</td>
                <td>
                  {i.measured}
                  {i.note ? <span className={styles.note}>{i.note}</span> : null}
                </td>
                <td>{i.cause}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : null}

      <div>
        <h2 className={styles.h2}>How to read this</h2>
        <p className={styles.small}>{report.how_to_read}</p>
      </div>
      <div className={styles.footer}>Measured by NetScope on this PC. Nothing was uploaded.</div>
    </article>
  );
}
