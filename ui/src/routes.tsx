import { Route, Routes } from 'react-router-dom';
import { Devices } from './screens/Devices';
import { Diagnose } from './screens/Diagnose';
import { Monitor } from './screens/Monitor';
import { Overview } from './screens/Overview';
import { Placeholder } from './screens/Placeholder';
import { Reports } from './screens/Reports';
import { Security } from './screens/Security';
import { Wifi } from './screens/Wifi';

export type NavItem = { path: string; label: string; milestone: number | null };

/** Sidebar order. Settings is pinned to the bottom by the Sidebar. */
export const NAV: NavItem[] = [
  { path: '/', label: 'Overview', milestone: null },
  { path: '/devices', label: 'Devices', milestone: 3 },
  { path: '/wifi', label: 'Wi-Fi', milestone: 4 },
  { path: '/diagnose', label: 'Diagnose', milestone: 2 },
  { path: '/monitor', label: 'Monitor', milestone: 5 },
  { path: '/reports', label: 'Reports', milestone: 5 },
  { path: '/security', label: 'Security', milestone: 6 },
  { path: '/settings', label: 'Settings', milestone: 8 },
];

/** Screens with their own route; the rest of NAV shows the placeholder. */
const BUILT = new Set(['/', '/devices', '/diagnose', '/wifi', '/monitor', '/reports', '/security']);

export function AppRoutes() {
  return (
    <Routes>
      <Route path="/" element={<Overview />} />
      <Route path="/devices" element={<Devices />} />
      <Route path="/diagnose" element={<Diagnose />} />
      <Route path="/wifi" element={<Wifi />} />
      <Route path="/monitor" element={<Monitor />} />
      <Route path="/reports" element={<Reports />} />
      <Route path="/security" element={<Security />} />
      {NAV.filter((n) => !BUILT.has(n.path)).map((n) => (
        <Route key={n.path} path={n.path} element={<Placeholder item={n} />} />
      ))}
    </Routes>
  );
}
