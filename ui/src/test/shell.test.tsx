import { render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { Sidebar } from '../components/Sidebar';
import { StatusBar } from '../components/StatusBar';

test('sidebar lists the eight screens in order', () => {
  render(
    <MemoryRouter>
      <Sidebar />
    </MemoryRouter>,
  );
  expect(screen.getAllByRole('link').map((a) => a.textContent?.split(/\d/)[0].trim())).toEqual([
    'Overview', 'Devices', 'Wi-Fi', 'Diagnose', 'Monitor', 'Reports', 'Security', 'Settings',
  ]);
});

test('status bar never relies on colour alone', () => {
  render(<StatusBar health={{ Paused: { reason: 'restarting' } }} store="Ok" values={{}} />);
  expect(screen.getByText(/paused: restarting/)).toBeInTheDocument();
});
