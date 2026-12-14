import { useEffect } from 'react';
import { BrowserRouter } from 'react-router-dom';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { Sidebar } from './components/Sidebar';
import { StatusBar } from './components/StatusBar';
import { TitleBar } from './components/TitleBar';
import { AppRoutes } from './routes';
import { syncTheme } from './theme/theme';
import styles from './App.module.css';

const queryClient = new QueryClient();

export function App() {
  useEffect(() => {
    syncTheme();
    if (typeof window.matchMedia !== 'function') return;
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    mq.addEventListener('change', syncTheme);
    return () => mq.removeEventListener('change', syncTheme);
  }, []);

  return (
    <QueryClientProvider client={queryClient}>
      <BrowserRouter>
        <div className={styles.shell}>
          <TitleBar />
          <div className={styles.body}>
            <Sidebar />
            <main className={styles.main}>
              <AppRoutes />
            </main>
          </div>
          {/* Task 13 feeds real health and latest values into the status bar. */}
          <StatusBar health="Running" store="Ok" values={{}} />
        </div>
      </BrowserRouter>
    </QueryClientProvider>
  );
}
