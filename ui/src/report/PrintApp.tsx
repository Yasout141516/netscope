import { useEffect, useState } from 'react';
import { commands, type PrintJob } from '../ipc/bindings';
import { InventoryReport } from './InventoryReport';
import { IspReport } from './IspReport';

/*
 * `get_print_job` hands the job over once; a second call returns null. The fallback
 * path focuses the window, and StrictMode mounts twice, so the read and the
 * print_ready call live at module level where no remount can repeat them.
 */
let job: Promise<PrintJob | null> | null = null;
let announced = false;

/** Tests only: forgets the cached job so each test starts like a fresh window. */
export function resetPrintJobForTests(): void {
  job = null;
  announced = false;
}

const frame = () => new Promise<void>((r) => requestAnimationFrame(() => r()));

async function settled(): Promise<void> {
  await document.fonts?.ready;
  await frame();
  await frame();
}

function readJob(): Promise<PrintJob | null> {
  return (job ??= commands.getPrintJob().catch(() => null));
}

async function announce(): Promise<void> {
  if (announced) return;
  announced = true;
  await settled();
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
      void announce();
    });
    return () => {
      live = false;
    };
  }, []);

  if (!state.done) return null;
  const j = state.job;
  if (j && 'Isp' in j && j.Isp) return <IspReport report={j.Isp} />;
  if (j && 'Inventory' in j && j.Inventory) {
    return <InventoryReport list={j.Inventory.list} generatedMs={j.Inventory.generated_ms} label={j.Inventory.label} />;
  }
  return <p>Nothing to print.</p>;
}
