import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import './theme/tokens.css';
import './theme/base.css';
import { App } from './App';
import { PrintApp } from './report/PrintApp';

const printing = new URLSearchParams(window.location.search).has('print');

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    {printing ? <PrintApp /> : <App />}
  </StrictMode>,
);
