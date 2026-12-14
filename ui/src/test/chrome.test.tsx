import { vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { App } from '../App';
import { TitleBar } from '../components/TitleBar';
import { AppRoutes } from '../routes';
import { statusFixture } from './fixtures';
import { emitEvent, listening, mockInvoke } from './tauriMock';

test('window controls and theme menu work without Tauri', async () => {
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <TitleBar />
      </MemoryRouter>
    </QueryClientProvider>,
  );
  for (const name of ['Minimise', 'Maximise', 'Close']) await user.click(screen.getByRole('button', { name }));

  await user.click(screen.getByRole('button', { name: /graphite/i }));
  await user.click(screen.getByRole('menuitemradio', { name: /midnight/i }));
  expect(document.documentElement.dataset.theme).toBe('midnight');
  expect(screen.queryByRole('menu')).not.toBeInTheDocument();
});

test('settings placeholder shows its milestone and the theme gallery', async () => {
  const user = userEvent.setup();
  render(
    <MemoryRouter initialEntries={['/settings']}>
      <AppRoutes />
    </MemoryRouter>,
  );
  expect(screen.getByText('Arrives in M8')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: /paper/i }));
  expect(document.documentElement.dataset.theme).toBe('paper');
});

const crumb = () => document.querySelector('.crumb')?.textContent?.replace(/\s+/g, ' ').trim();

test('the breadcrumb names the current network', async () => {
  render(<App initialPath="/" />);
  await vi.waitFor(() => expect(crumb()).toBe('HomeNet / Overview'));
  await listening('network-changed');
  emitEvent('network-changed', { network_id: null, label: 'No network', profile: 'Unknown', vpn: false, identity_fallback: false });
  await vi.waitFor(() => expect(crumb()).toBe('NetScope / Overview'));
});

test('the breadcrumb says NetScope before any network is known', async () => {
  mockInvoke('get_status', statusFixture({ network: null }));
  render(<App initialPath="/" />);
  await screen.findAllByRole('row');
  expect(crumb()).toBe('NetScope / Overview');
});
