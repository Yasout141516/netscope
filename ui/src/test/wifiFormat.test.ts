import type { Band, BandView } from '../ipc/bindings';
import { ADVICE_WORD, BAND_LABEL, bandsText, chartMax, dbm, defaultBand, eventLine, overlapNote, QUALITY, SECURITY_LABEL, WORD } from '../screens/wifiFormat';

test('dbm uses a real minus sign', () => {
  expect(dbm(-48)).toBe('\u221248 dBm');
});

test('overlapNote words zero, one and many', () => {
  expect(overlapNote(0)).toBe('No nearby network overlaps it');
  expect(overlapNote(1)).toBe('Overlaps with 1 nearby network');
  expect(overlapNote(8)).toBe('Overlaps with 8 nearby networks');
});

test('eventLine has both shapes', () => {
  const at = new Date(2026, 11, 14, 14, 32, 0).getTime();
  expect(eventLine({ kind: 'ScanComplete', ts_ms: at, networks: 18, duration_ms: 2100 })).toBe('14:32:00 scan.complete 18 networks 2.1 s');
  const weak = new Date(2026, 11, 14, 8, 10, 44).getTime();
  expect(eventLine({ kind: 'WeakSignal', start_ms: weak, minutes: 15, worst_dbm: -79 })).toBe('08:10:44 wifi.weak \u221279 dBm 15 min');
});

test('eventLine says "1 network" for one', () => {
  const at = new Date(2026, 11, 14, 14, 32, 0).getTime();
  expect(eventLine({ kind: 'ScanComplete', ts_ms: at, networks: 1, duration_ms: 900 })).toBe('14:32:00 scan.complete 1 network 0.9 s');
});

test('label maps', () => {
  expect(BAND_LABEL.Ghz24).toBe('2.4 GHz');
  expect(SECURITY_LABEL.Wpa2Wpa3).toBe('WPA2/WPA3');
  expect(SECURITY_LABEL.Owe).toBe('Enhanced Open');
  expect(QUALITY.Fair).toBe('--warn');
  expect(WORD.StrongNeighbour).toEqual({ text: 'Strong neighbour', tone: '--warn' });
  expect(ADVICE_WORD.NoData).toEqual({ text: 'No data', tone: '--dim' });
});

test('bands join with a plus and the chart axis rounds up to 10', () => {
  expect(bandsText(['Ghz24', 'Ghz5'])).toBe('2.4 + 5 GHz');
  expect(bandsText(['Ghz5'])).toBe('5 GHz');
  expect(chartMax(0)).toBe(10);
  expect(chartMax(9)).toBe(10);
  expect(chartMax(11)).toBe(20);
  expect(chartMax(20)).toBe(20);
  expect(chartMax(21)).toBe(30);
  for (const n of [0, 7, 11, 15, 23, 25, 99]) expect(Number.isInteger(chartMax(n) / 2)).toBe(true);
});

test('defaultBand follows the link, then your network, then 2.4 GHz', () => {
  const view = (band: Band, your: number | null, n = 0) => ({ band, bars: n ? [{ channel: 1, yours: 0, others: n }] : [], your_channel: your, overlaps: 0, best_channel: null }) as unknown as BandView;
  const all = [view('Ghz24', null), view('Ghz5', null), view('Ghz6', null)];
  expect(defaultBand({ band: 'Ghz5', channel: 36 }, all)).toBe('Ghz5');
  expect(defaultBand({ band: 'Ghz6', channel: 37 }, all)).toBe('Ghz6');
  expect(defaultBand({ band: null, channel: 161 }, [view('Ghz24', 6), view('Ghz5', 161)])).toBe('Ghz5');
  expect(defaultBand({ band: null, channel: 161 }, [view('Ghz24', null, 3), view('Ghz5', null, 2)])).toBe('Ghz24');
  expect(defaultBand({ band: null, channel: 161 }, [view('Ghz24', null), view('Ghz5', null, 2)])).toBe('Ghz5');
  expect(defaultBand({ band: null, channel: 161 }, [])).toBe('Ghz24');
  expect(defaultBand(null, [])).toBe('Ghz24');
});
