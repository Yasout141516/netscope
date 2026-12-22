import { useEffect, useState } from 'react';
import { commands, type PrintJob } from '../ipc/bindings';
import { InventoryReport } from './InventoryReport';
import { IspReport } from './IspReport';

/*
 * `get_print_job` hands the job over once; a second call returns null. The fallback
 * path focuses the window, and StrictMode mounts twice, so the read and the
 * print_ready call live at module level where no remount can repeat them.
 */
let printJobRead: Promise<PrintJob | null> | null = null;
let printReadySent = false;

/** Test-only: clears the module state above so each test starts like a fresh window. Production never calls this. */
export function resetPrintJobForTests(): void {
  printJobRead = null;
  printReadySent = false;
}

/** A hidden WebView2 window can pause requestAnimationFrame, so a 250 ms timer is the backstop. */
const PAINT_FALLBACK_MS = 250;

/** Resolves after two animation frames, or after PAINT_FALLBACK_MS if frames are paused, whichever comes first. */
function painted(): Promise<void> {
  return new Promise<void>((resolve) => {
    const timer = setTimeout(done, PAINT_FALLBACK_MS);
    function done() {
      clearTimeout(timer);
      resolve();
    }
    requestAnimationFrame(() => requestAnimationFrame(done));
  });
}

function readJob(): Promise<PrintJob | null> {
  return (printJobRead ??= commands.getPrintJob().catch(() => null));
}

/** Runs only after the report (or "Nothing to print.") has committed; sends print_ready exactly once. */
async function announce(): Promise<void> {
  if (printReadySent) return;
  printReadySent = true;
  await document.fonts?.ready;
  await painted();
  await commands.printReady().catch(() => undefined);
}

/** The hidden print window's page: Paper, one report, then tells Rust it is ready. */
export function PrintApp() {
  const [state, setState] = useState<{ done: boolean; job: PrintJob | null }>({ done: false, job: null });

  useEffect(() => {
    document.documentElement.dataset.theme = 'paper';
    let live = true;
    void readJob().then((j) => {
      if (live) setState({ done: true, job: j });
    });
    return () => {
      live = false;
    };
  }, []);

  useEffect(() => {
    if (state.done) void announce();
  }, [state.done]);

  if (!state.done) return null;
  const j = state.job;
  if (j && 'Isp' in j && j.Isp) return <IspReport report={j.Isp} />;
  if (j && 'Inventory' in j && j.Inventory) {
    return <InventoryReport list={j.Inventory.list} generatedMs={j.Inventory.generated_ms} label={j.Inventory.label} />;
  }
  return <p>Nothing to print.</p>;
}
