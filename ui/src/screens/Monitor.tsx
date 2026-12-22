import { useCallback, useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import { Button } from '../components/Button';
import { HourChart } from '../components/HourChart';
import { Inspector } from '../components/Inspector';
import { Kbd } from '../components/Kbd';
import { StatusLabel } from '../components/StatusLabel';
import type { Tone } from '../components/StatusLabel';
import { WeekGrid } from '../components/WeekGrid';
import { useHotkeys } from '../components/useHotkeys';
import { errorText, NO_NETWORK_TEXT, useNetwork } from '../ipc/client';
import { useMonitorWeek } from '../ipc/history';
import type { MonitorWeek } from '../ipc/history';
import { CULPRIT_TEXT } from './diagnoseFormat';
import { cellWord, cutShortText, eveningTakeaway, eventStatus, hourLabel, hourStart, statusLine, weekdayName } from './monitorFormat';
import { duration, when } from './overviewFormat';
import styles from './Monitor.module.css';

/** Where the internet is called slow, drawn as the chart's reference line. */
const SLOW_INTERNET_MS = 150;
/** Shown when an incident has no stored verdict. */
export const NO_VERDICT = 'No verdict is available for this incident.';
const HINT = 'Click an hour in the grid or a row in the table to inspect it.';

type Event = MonitorWeek['events'][number];
type Selection = { kind: 'hour'; index: number } | { kind: 'event'; id: number } | null;

const eventTone = (e: Event): Tone => (e.outage ? 'bad' : 'warn');
const weekTone = (events: Event[]): Tone => (events.some((e) => e.outage) ? 'bad' : events.length ? 'warn' : 'ok');
/** The layer the verdict of record names; never the incident's `worst` kind, which can be the ISP hop alone. */
function layerText(e: Event): string {
  if (!e.culprit || e.culprit === 'None') return '\u2014';
  return e.confidence === 'High' ? CULPRIT_TEXT[e.culprit] : 'Not sure';
}

type LogLine = { ts: number; text: string; bad: boolean };

/** One line per incident start and end, newest first. */
function logLines(events: Event[], now: number): { ts: number; when: string; text: string; bad: boolean }[] {
  const lines: LogLine[] = events.flatMap((e) => {
    const { incident: i } = e;
    const out: LogLine[] = [{ ts: i.start_ms, text: e.outage ? 'Outage started' : 'Slow period started', bad: e.outage }];
    if (i.end_ms != null) {
      out.push({ ts: i.end_ms, text: cutShortText(i.notes) ?? `Ended after ${duration(i.start_ms, i.end_ms)}`, bad: false });
    }
    return out;
  });
  return lines.sort((a, b) => b.ts - a.ts).map((l) => ({ ...l, when: when(l.ts, now) }));
}

export function Monitor() {
  const networkId = useNetwork()?.network_id ?? null;
  const [outagesOnly, setOutagesOnly] = useState(false);
  const toggle = useCallback(() => setOutagesOnly((v) => !v), []);
  useHotkeys({ o: toggle });
  // A selection belongs to the network it was made on: another network starts afresh.
  return <MonitorBody key={networkId ?? ''} outagesOnly={outagesOnly} onToggle={toggle} />;
}

function MonitorBody({ outagesOnly, onToggle: toggle }: { outagesOnly: boolean; onToggle: () => void }) {
  const query = useMonitorWeek();
  const week = query.data;
  const [selection, setSelection] = useState<Selection>(null);
  const selectHour = useCallback((index: number) => setSelection({ kind: 'hour', index }), []);
  // Worked out once per fetched week, not on every hover or selection.
  const derived = useMemo(() => {
    if (!week) return null;
    const now = Date.now();
    return {
      now,
      log: logLines(week.events, now),
      takeaway: eveningTakeaway(week.evening_p95_ms, week.daytime_p95_ms),
      titles: new Map(week.events.flatMap((e) => (e.headline ? [[e.incident.id, e.headline] as const] : []))),
    };
  }, [week]);
  const selectedEvent = selection?.kind === 'event' ? week?.events.find((e) => e.incident.id === selection.id) : undefined;
  const span = useMemo(
    () => (selectedEvent ? { startMs: selectedEvent.incident.start_ms, endMs: selectedEvent.incident.end_ms ?? null } : null),
    [selectedEvent],
  );

  const heading = <h1 className={styles.h1}>Monitor</h1>;
  if (!week || !derived) {
    return (
      <div className={styles.layout}>
        <div className={styles.content}>
          {heading}
          {query.isError ? (
            <p role="alert" className={styles.error}>{errorText(query.error)}</p>
          ) : (
            query.data === null && <p className={styles.note}>{NO_NETWORK_TEXT}</p>
          )}
        </div>
      </div>
    );
  }

  const { now, log, takeaway, titles } = derived;
  const events = outagesOnly ? week.events.filter((e) => e.outage) : week.events;
  const selectedHour = selection?.kind === 'hour' ? selection.index : null;

  return (
    <div className={styles.layout}>
      <div className={styles.content}>
        <div className={styles.top}>
          {heading}
          <Button aria-pressed={outagesOnly} className={outagesOnly ? styles.on : undefined} onClick={toggle}>
            Outages only <Kbd>O</Kbd>
          </Button>
        </div>
        {query.isError && <p role="alert" className={styles.error}>{errorText(query.error)}</p>}

        <p className={styles.status}>
          <StatusLabel tone={weekTone(week.events)} text={statusLine(week)} />
        </p>

        <section className={styles.panel} aria-labelledby="grid-h">
          <h2 id="grid-h" className={styles.h2}>This week, hour by hour</h2>
          <WeekGrid
            fromMs={week.from_ms}
            cells={week.cells}
            outagesOnly={outagesOnly}
            selected={selectedHour}
            titles={titles}
            span={span}
            onSelect={selectHour}
          />
        </section>

        <section aria-labelledby="events-h">
          <h2 id="events-h" className={`${styles.h2} ${styles.sectionHead}`}>Events</h2>
          {events.length ? (
            <div className={styles.tableWrap}>
              <table className={styles.table}>
                <thead>
                  <tr>
                    <th scope="col">When</th>
                    <th scope="col">Length</th>
                    <th scope="col">Layer</th>
                    <th scope="col">Status</th>
                    <th scope="col">What happened</th>
                  </tr>
                </thead>
                <tbody>
                  {events.map((e) => {
                    const i = e.incident;
                    const on = selectedEvent?.incident.id === i.id;
                    const status = eventStatus(e);
                    return (
                      <tr key={i.id} className={on ? styles.row : undefined}>
                        <th scope="row">
                          <button
                            type="button"
                            className={`${styles.pick} mono`}
                            aria-pressed={on}
                            onClick={() => setSelection({ kind: 'event', id: i.id })}
                          >
                            {when(i.start_ms, now)}
                          </button>
                        </th>
                        <td className="mono">{duration(i.start_ms, i.end_ms)}</td>
                        <td>{layerText(e)}</td>
                        <td>
                          <StatusLabel tone={eventTone(e)} text={status} tinted />
                        </td>
                        <td className={styles.what}>{e.headline ?? NO_VERDICT}</td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          ) : (
            <p className={styles.note}>
              {outagesOnly ? 'No outages this week.' : 'Nothing to show. No outages or slow periods this week.'}
            </p>
          )}
        </section>

        <section className={styles.panel} aria-labelledby="hours-h">
          <h2 id="hours-h" className={styles.h2}>
            Latency by time of day <span className={styles.sub}>· p95 over 7 days</span>
          </h2>
          <HourChart hours={week.hours} thresholdMs={SLOW_INTERNET_MS} />
          {takeaway && <p className={styles.note}>{takeaway}</p>}
        </section>

        <div>
          <h2 id="log-h" className={`${styles.h2} ${styles.sectionHead}`}>Log</h2>
          {log.length ? (
            <div className={`${styles.log} mono`} role="region" aria-labelledby="log-h" tabIndex={0}>
              {log.map((l, n) => (
                <div key={n}>
                  <span className={styles.logTime}>{l.when}</span>
                  <span className={l.bad ? styles.badText : undefined}>{l.text}</span>
                </div>
              ))}
            </div>
          ) : (
            <p className={styles.note}>Nothing to log this week.</p>
          )}
        </div>
      </div>

      <div className={styles.inspector}>
        <Panel week={week} selection={selection} event={selectedEvent} />
      </div>
    </div>
  );
}

function Panel({ week, selection, event }: { week: MonitorWeek; selection: Selection; event: Event | undefined }) {
  if (selection?.kind === 'event' && event) return <EventDetails event={event} />;
  if (selection?.kind === 'hour') {
    const cell = week.cells[selection.index];
    if (cell) {
      const start = hourStart(week.from_ms, selection.index);
      return (
        <Inspector title="Inspector">
          <h3 className={styles.name}>{hourLabel(weekdayName(start), new Date(start).getHours())}</h3>
          <div className={styles.detail}>{cellWord(cell.state)}</div>
          <div className={styles.detail}>{cell.minutes} of 60 minutes recorded</div>
        </Inspector>
      );
    }
  }
  return (
    <Inspector title="Inspector">
      <p className={styles.detail}>{HINT}</p>
    </Inspector>
  );
}

function EventDetails({ event: e }: { event: Event }) {
  const i = e.incident;
  const status = eventStatus(e);
  const cut = cutShortText(i.notes);
  return (
    <Inspector title="Inspector">
      <h3 className={styles.name}>{e.headline ?? NO_VERDICT}</h3>
      <StatusLabel tone={eventTone(e)} text={status} tinted />
      <dl className={`${styles.facts} mono`}>
        <dt>layer</dt>
        <dd>{layerText(e)}</dd>
        {cut && (
          <>
            <dt>cut short</dt>
            <dd>{cut}</dd>
          </>
        )}
      </dl>
      <div>
        <Link to={`/diagnose?incident=${i.id}`} className={styles.openLink}>
          Open diagnosis
        </Link>
      </div>
    </Inspector>
  );
}
