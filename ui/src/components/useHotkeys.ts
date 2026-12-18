import { useEffect, useRef } from 'react';

/** True when keys are going into a text field, so single-letter shortcuts stand aside. */
export const isTyping = (t: EventTarget | null): boolean =>
  t instanceof HTMLElement && (t.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName));

/**
 * Single-letter shortcuts on the window, keyed by lower-case letter. Ignored with
 * Ctrl, Meta or Alt held, or while typing. The handlers from the latest render run.
 */
export function useHotkeys(keys: Record<string, () => void>) {
  const latest = useRef(keys);
  latest.current = keys;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey || isTyping(e.target)) return;
      latest.current[e.key.toLowerCase()]?.();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);
}
