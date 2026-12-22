import { StrictMode } from 'react';
import type { ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import './theme/tokens.css';
import './theme/base.css';

const printing = new URLSearchParams(window.location.search).has('print');

/** Each window loads only its own entry: the print window never evaluates the app, nor the app the print page. */
async function entry(): Promise<ReactNode> {
  if (printing) {
    const { PrintApp } = await import('./report/PrintApp');
    return <PrintApp />;
  }
  const { App } = await import('./App');
  return <App />;
}

void entry().then((node) => createRoot(document.getElementById('root')!).render(<StrictMode>{node}</StrictMode>));
