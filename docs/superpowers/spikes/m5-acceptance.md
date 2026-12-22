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

1. [ ] With a real incident in the database, open Monitor. The grid, events and chart match what happened.
2. [ ] On Reports, export the ISP PDF. Open it in Edge and in one other PDF reader. It is one A4 page and reads well.
3. [ ] For each incident in the PDF, open its diagnosis. Check by hand that the verdict and the measured figures are right. Do this before you send any report (see section 2 of `docs/superpowers/specs/2026-12-21-netscope-m5-monitor-reports-design.md`).
4. [ ] Copy the summary into an email draft. It reads as plain text.
5. [ ] Export the inventory CSV and open it in Excel. The columns line up, and names with accents show correctly. Export the inventory PDF.
6. [ ] Force a write error by saving to a protected path: in the Save dialog, save into `C:\Windows\` (Windows refuses without admin; a read-only folder may not fail on NTFS). Note the message you get. Expected: a "Couldn't save the PDF" message and no crash.
7. [ ] Record real incidents over several days. Quit the app. In PowerShell, run `$env:NETSCOPE_RECORD = "1"; D:\NetScope-test\NetScope.exe`. Leave the app running. Each closed incident is saved as a file in `%APPDATA%\NetScope\records`, named by its start time in milliseconds (for example `1234567.json`). Check those verdicts by hand. This closes the gap where verdicts were never checked against real data.
8. [ ] Save dialog: click Export on Reports. The real Save dialog opens. Click Cancel. Nothing is saved, and the app stays as it was. Then export again and click Save. The file is saved.
9. [ ] Overwrite: make an empty PDF in your test folder. Open Notepad, save an empty file as `test.pdf` with the type set to "All files". Or right-click in the folder, choose New, then Text Document, and rename it to `test.pdf`. Windows may ask you to confirm the new extension. Say Yes. Export the report to that same file name and confirm the overwrite. The export succeeds. Open the file. It shows the report, not a broken file.
10. [ ] Print fallback: you usually cannot force this by hand. It runs only when the PDF cannot be rendered, or when the print page is not ready within 15 seconds. If it ever appears, check that the print dialog shows only the report and not the app's screens. Otherwise, write "not forced" here. Automated tests cover this path.
11. [ ] Close while saving: open a Save dialog from Reports. While it is still open, close the app. The app closes. It does not crash, hang or show an error.
12. [ ] Margins: export a report PDF and open it in Edge. The margins are about 16 mm (about 45 pt) on every side. They are not doubled to about 32 mm.
13. [ ] Stale print window: force the fallback so the system print dialog opens (if you can; otherwise write "not forced"). Leave that dialog open, then start a new export from the main window. Expected: the old print window closes, the new export proceeds, and nothing crashes.
14. [ ] Replace an existing PDF: export the report into your test folder as `test.pdf`. Export it again to the same name and confirm the overwrite. The export succeeds, and `test.pdf` now shows the new report (check the "Generated" time). The old file is only replaced once the export has succeeded: if an export fails, the old `test.pdf` is still there and still opens.
15. [ ] File open in a viewer: open `test.pdf` in Edge or another PDF reader and leave it open. Export the report to `test.pdf` again and confirm the overwrite. Expected: a "Couldn't save the PDF" message and no crash. Close the reader and open `test.pdf`. It is the old report and opens fine. Some readers don't lock the file they show; if the export succeeds instead, write down which reader you used, and check that `test.pdf` opens and shows the new report.
16. [ ] After a long wait: if an export ever takes about 30 seconds and then opens the print dialog instead of saving, check that the dialog shows the report, not a blank page or the app's screens. Then look in the folder you picked. You may find a leftover file named like `.test.pdf.netscope-tmp-1234-0.pdf`. It is safe to delete. If this never happens, write "not seen" here.
