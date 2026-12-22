# M5 acceptance (Monitor and Reports)

Branch `feat/m5-monitor-reports`. Items marked PENDING - USER need you to run
them by hand; each has exact steps.

## Spike

Can a hidden Tauri window be saved as an A4 PDF through WebView2's
`ICoreWebView2_7::PrintToPdf`? Code: `src-tauri/src/pdf.rs`, example
`src-tauri/examples/print_spike.rs`.

The example opens no visible window, registers no plugins, opens no database and
never touches `%APPDATA%\NetScope`. It loads the current UI's
`index.html?print=1` (there is no print page yet, so this is the normal app
shell) in a hidden, unfocused 794 x 1123 window with no taskbar button (the
setup the real print window will use), waits 3 s, prints it with 16 mm margins
to `%TEMP%\netscope-print-spike.pdf`, prints the byte count and timings, and exits.
Console errors about unregistered app commands are expected.

- [x] DONE - USER (2026-12-21) - Ran the spike. From PowerShell in `D:\netscope`:

  ```powershell
  $env:CARGO_TARGET_DIR = "D:\cargo-target\netscope"
  & E:/pnpm/bin/pnpm.cmd -C ui build
  cargo run -p netscope-app --example print_spike --features tauri/custom-protocol
  ```

  `--features tauri/custom-protocol` makes the debug build embed `ui/dist`;
  without it the window loads the Vite dev server (`localhost:1420`) instead.

  On success it prints `wrote ...`, `bytes: N`, `PrintToPdf took N ms` and
  `total since launch N ms`, and exits with code 0. On failure it prints the
  error (for example `PDF printing timed out`) and exits with code 1.

  Then open `%TEMP%\netscope-print-spike.pdf` (Edge is fine) and record:

  - Exit code / message: not captured (the owner ran it; the file below was written at 22:03:16).
  - PDF exists: yes, `%TEMP%\netscope-print-spike.pdf`.
  - PDF opens: yes, one page, with selectable text (not an image).
  - Page size is A4 (Edge: Document properties, or 210 x 297 mm): yes, MediaBox 594.96 x 841.92 pt (210 x 297 mm).
  - Shows the page (the app shell, not blank or an error page): yes, the app shell (sidebar, title bar, status bar "paused: starting"); dark theme backgrounds printed.
  - Margins look about 16 mm on every side: yes, about 45 pt (16 mm) to the content on every side.
  - Byte count: 49 378.
  - PrintToPdf time (ms): not captured.
  - Total since launch (ms): not captured.

- Result: PASS. A hidden, unfocused window prints to an A4 PDF with the 16 mm margins from the print settings (Ruling E). Backgrounds print, so the print page (Task 9) must set its own light background and not inherit the app theme. Task 8 may start.
- Ruling (only if it fails and can't be fixed in Task 1):

## Owner acceptance steps (M5)

The owner does these by hand. Agents never run the app. Tick each box when the
step passes. If a step fails, write down what you saw next to it.

Use a test folder for exported files. Do not use `%APPDATA%\NetScope`.

1. - [ ] With a real incident in the database, open Monitor. The grid, events and chart match what happened.
2. - [ ] On Reports, export the ISP PDF. Open it in Edge and in one other PDF reader. It is one A4 page and reads well.
3. - [ ] For each incident in the PDF, open its diagnosis. Check by hand that the verdict and the measured figures are right. Do this before you send any report (design §2).
4. - [ ] Copy the summary into an email draft. It reads as plain text.
5. - [ ] Export the inventory CSV and open it in Excel. The columns line up, and names with accents show correctly. Export the inventory PDF.
6. - [ ] Force the fallback once if you can. For example, save to a read-only folder to cause a write error. Note what happened.
7. - [ ] Set `NETSCOPE_RECORD=1` and record over the coming days. This closes the verdict-trust gap the handoff flagged.
8. - [ ] Save dialog: click Export on Reports. The real Save dialog opens. Click Cancel. Nothing is saved, and the app stays as it was. Then export again and click Save. The file is saved.
9. - [ ] Overwrite: create an empty 0-byte PDF file in your test folder. Export the report to that same file name and confirm the overwrite. The export succeeds. Open the file. It shows the report, not a broken file.
10. - [ ] Print fallback: trigger the print-dialog fallback. Its window opens. The print preview shows only the report, not the app's sidebar, title bar or status bar. Cancel the print dialog or print, as you like.
11. - [ ] Close while saving: open a Save dialog from Reports. While it is still open, close the app. The app closes. It does not crash, hang or show an error.
12. - [ ] Margins: export a report PDF and open it in Edge. The margins are about 16 mm (about 45 pt) on every side. They are not doubled to about 32 mm.
