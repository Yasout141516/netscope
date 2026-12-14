import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';
import { TitleBar } from '../components/TitleBar';
import { AppRoutes } from '../routes';

test('window controls and theme menu work without Tauri', async () => {
  const user = userEvent.setup();
  render(
    <MemoryRouter>
      <TitleBar />
    </MemoryRouter>,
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
