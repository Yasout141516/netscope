// Hand-written stand-in for the tauri-specta output (Task 12 replaces this file).
// Shapes match Rust serde's default externally-tagged JSON.
export type LayerState = 'Ok' | 'Slow' | 'Down' | 'Asleep' | 'NotUsed';
export type MonitorHealth = 'Running' | { Paused: { reason: string } } | 'Stalled';
export type StoreHealth = 'Ok' | { Failing: { reason: string; buffered: number } };
export type Range = 'H1' | 'H24' | 'D7';
export type Profile = 'Unknown' | 'Home' | 'NotMine';
