import type { Culprit, Verdict } from '../ipc/bindings';
import { CULPRIT_TEXT, dayLabel, defaultRow, LAYER_META } from '../screens/diagnoseFormat';
import { when } from '../screens/overviewFormat';

describe('dayLabel', () => {
  const now = new Date(2026, 11, 14, 15, 0).getTime(); // Mon 14 Dec, local
  const at = (d: number, h: number, m: number, mo = 11) => new Date(2026, mo, d, h, m).getTime();
  test.each([
    [at(14, 8, 15), 'Today 08:15'],
    [at(14, 0, 30), 'Today 00:30'],
    [at(13, 23, 30), 'Yesterday 23:30'],
    [at(13, 21, 40), 'Yesterday 21:40'],
    [at(10, 19, 5), 'Thu 19:05'],
    [at(8, 9, 0), 'Tue 09:00'],
    [at(7, 9, 0), '7 Dec 09:00'],
    [at(3, 8, 10), '3 Dec 08:10'],
  ])('%#', (ms, label) => expect(dayLabel(ms, now)).toBe(label));
});

// The short form Overview shows shares dayLabel's day arithmetic.
describe('when', () => {
  const now = new Date(2026, 11, 14, 15, 0).getTime(); // Mon 14 Dec, local
  const at = (d: number, h: number, m: number) => new Date(2026, 11, d, h, m).getTime();
  test.each([
    [at(14, 8, 15), '08:15'],
    [at(13, 23, 30), 'yest 23:30'],
    [at(10, 19, 5), 'thu 19:05'],
    [at(7, 9, 0), '7 Dec 09:00'],
  ])('%#', (ms, label) => expect(when(ms, now)).toBe(label));
});

// Drift pins: these are client copies of values in the Rust core
// (detector.rs Thresholds default, evidence.rs WIFI_SLOW_BELOW, copy.rs badge). A change there should fail here.
describe('core copies', () => {
  test('healthy thresholds match the documented defaults', () => {
    expect(LAYER_META.Router.healthy).toBe('under 30 ms, under 3% loss');
    expect(LAYER_META.Dns.healthy).toBe('under 150 ms, under 3% loss');
    expect(LAYER_META.Dns.test).toBe('resolve 12 names');
    expect(LAYER_META.Isp.healthy).toBe('under 80 ms, under 3% loss');
    expect(LAYER_META.Internet.healthy).toBe('under 150 ms, under 3% loss');
    expect(LAYER_META.Wifi.healthy).toBe('stronger than −75 dBm');
  });
  test('the default row is the layer that was blamed', () => {
    const row = (culprit: Culprit) => defaultRow({ culprit } as Verdict);
    expect(row('BeyondRouter')).toBe(5); // Internet: no provider hop was found
    expect(row('BeyondProvider')).toBe(5);
    expect(row('Provider')).toBe(4);
  });
  test('culprit text matches the core badges without the dot', () => {
    expect(CULPRIT_TEXT).toEqual({
      None: 'No culprit',
      Pc: 'Culprit: this PC',
      Wifi: 'Culprit: your Wi-Fi',
      Router: 'Culprit: your router',
      Dns: 'Culprit: DNS',
      Provider: 'Culprit: your provider',
      BeyondProvider: 'Culprit: beyond your provider',
      BeyondRouter: 'Culprit: beyond your router',
    });
  });
});
