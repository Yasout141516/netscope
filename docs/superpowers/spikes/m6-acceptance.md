# M6 acceptance (Security)

Branch `feat/m6-security`. Every item is PENDING - USER: the agent that wrote this
does not run the app, so you run each step by hand and fill in the `Result` line.
Write what you saw, not what you expected. Do not paste router passwords, SSIDs,
IP addresses or MAC addresses here; say "yes" or "no" or describe the setting.

## Setup

- [ ] PENDING - USER: Start NetScope from the repo, then check the Security screen
  loads. Result: PENDING

Start steps (run from the repo folder):

1. Open Git Bash in the repo folder and run `pnpm -C ui tauri dev`. This is the
   same dev command as in `m1-acceptance.md`.
2. Note: `E:\pnpm\bin\pnpm.cmd` is currently missing, so from PowerShell
   `& E:/pnpm/bin/pnpm.cmd -C ui tauri dev` fails. Use Git Bash as in step 1, or
   reinstall pnpm.
3. Running this build upgrades NetScope's database to the M6 version (v6). That is
   expected. To go back to an earlier build, first close NetScope fully, including
   from the tray icon if it is there. Then copy `%APPDATA%\NetScope\netscope.db`
   together with any `netscope.db-wal` and `netscope.db-shm` files beside it.

For an installed copy, build as in `m4-acceptance.md` (`pnpm -C ui tauri build`).

## Window permissions

Each window can now call only its own commands. The main window can call all of
them. The hidden print window, used for PDF exports, can only read its print job
and say it is ready. A mistake here shows up as a screen that stays empty or shows
an error with the words "not allowed" (or "ACL"), so walk through every screen once.

Steps: start NetScope, then open each sidebar item in turn: Overview, Devices,
Wi-Fi, Diagnose, Monitor, Reports, Security and Settings. On each one, use its
main button once (for example Scan on Devices, "Run test now" on Diagnose and
Re-check on Security). Then on Reports, export "ISP complaint" as a PDF, export
"Network inventory" as a PDF, and save "Network inventory" as a CSV.

- [ ] PENDING - USER: NetScope starts and the main window opens as usual. Result:
  PENDING
- [ ] PENDING - USER: Every screen loads its data and its main button works. No
  screen shows "not allowed" or "ACL". The title bar's minimise and maximise buttons
  work, close hides the window to the tray, and you can drag the window by its
  title bar. Result: PENDING
- [ ] PENDING - USER: Both PDF exports save a file, and each opens as a filled-in
  report, not a blank page or "Nothing to print.". This shows the print window
  could read its job and report back. The CSV saves too. Result: PENDING
- [ ] PENDING - USER: If you built an installed copy, repeat the PDF export there
  once. Result: PENDING

## Home network and first check

Steps: open Devices and mark this network as Home ("Mark this network as Home").
Then open Security from the sidebar and wait for the first check (about 10 s).

- [ ] PENDING - USER: Mark the home network as Home, open Security, wait for the
  first check. The header shows "Checked N devices and your router, … ago" and the
  findings table fills in. Result: PENDING

## Record what each check found

Compare each finding with the router's own admin page and with the device itself
(see "Check each finding by hand" below). Write what the app says and what the
router or device says. Use "on" or "off", and a number where asked.

- [ ] PENDING - USER: UPnP. App says: PENDING. Router says: PENDING. Rule count
  (app): PENDING. Result: PENDING
- [ ] PENDING - USER: WPS. App says: PENDING. Router says: PENDING. Result: PENDING
- [ ] PENDING - USER: Wi-Fi encryption. App says: PENDING. Router says: PENDING.
  Result: PENDING
- [ ] PENDING - USER: Admin page over HTTP and HTTPS. App says: PENDING. Router says:
  PENDING. Result: PENDING
- [ ] PENDING - USER: Risky ports (Exposure by device, "Open ports"). App says:
  PENDING. Device or router says: PENDING. Result: PENDING
- [ ] PENDING - USER: Unknown devices. App says: PENDING. Devices screen says:
  PENDING. Result: PENDING

## Check each finding by hand

Do this before you trust any finding. Check all six finding types, not only UPnP
and WPS. Where to confirm each one:

1. **UPnP**: router admin page, the UPnP section. Count the port rules there.
2. **WPS**: router admin page, the WPS section (often under Wireless).
3. **Wi-Fi encryption**: router admin page, the wireless security setting. It should
   be WPA2 or WPA3.
4. **Admin page over HTTP and HTTPS**: router admin page, the remote management or
   admin access setting. Check whether it is reachable from the LAN over HTTP or
   HTTPS.
5. **Risky ports**: the device itself, or the port list in the Security screen's
   "Exposure by device". Confirm on the device or router which services listen.
6. **Unknown devices**: the Devices screen. Compare its names and MACs with the
   devices you know you own.

If the app and the router or device disagree on any of the six, write the mismatch
in that item's Result line. A finding that is wrong is a bug to report, not
something to act on.

- [ ] PENDING - USER: Confirm all six findings above against the router or device.
  Write any mismatch in the Result line. Result: PENDING
- [ ] PENDING - USER: For at least one "Review" finding, read its "What it is",
  "Why it matters" and "What to do" in the Inspector. Check that the advice is right
  for your network and makes sense. Result: PENDING

## Open router page

Steps: at the top of Security, press "Open router page" (or key O). The button is
greyed out when no router was found in the scan, so there is nothing to open then.

- [ ] PENDING - USER: "Open router page" opens the router's login page in your normal
  browser (not inside NetScope). Result: PENDING
- [ ] PENDING - USER: NetScope never asks for the router password and never stores
  one. Check the Security screen, the Settings screen and the app's data folder
  (`%APPDATA%\NetScope`) for any password. Result: PENDING

## Mark and ignore findings

Steps: select a finding that is not OK (OK rows cannot be marked). Use the Inspector
buttons "Mark as known" (M) and "Ignore" (I). Press the button again to undo it. It
goes back to "Mark as known" or "Ignore".

- [ ] PENDING - USER: Press "Ignore" on a finding. Its Status changes to "Ignored",
  the row moves below the others and is dimmed. Result: PENDING
- [ ] PENDING - USER: Press "Re-check" (R). Confirm the finding is still "Ignored"
  after the check finishes. Result: PENDING
- [ ] PENDING - USER: Press "Mark as known" on a different finding, then "Re-check".
  Confirm it still reads "Known". Result: PENDING
- [ ] PENDING - USER: Close NetScope, start it again and open Security. Confirm the
  Ignored and Known marks are still there. Result: PENDING

## Refusal on a network that is not Home

Steps: on a network that is not marked Home (for example, mobile hotspot or a
public Wi-Fi, or set this network back to not Home in Devices), open Security.

- [ ] PENDING - USER: On the non-Home network, the screen shows only the Security
  heading and the refusal message "Security checks run on networks you've marked as
  home." There is no check time line, no findings table, no exposure table and no
  "Checking…". Result: PENDING
- [ ] PENDING - USER: On the non-Home network, there is no number badge next to
  Security in the sidebar. Result: PENDING

## Failure cases

There are two separate runs here. Do the first run, then do the second run on its
own.

Run 1, disconnect: start a check (press "Re-check"), then disconnect from Wi-Fi
while it runs.

- [ ] PENDING - USER: Run 1, Wi-Fi disconnected during a check. The screen shows an
  error or a partial result, and NetScope does not crash or freeze. Result: PENDING

Run 2, router off: reconnect to Wi-Fi first. Start a check, then turn the router off
while it runs.

- [ ] PENDING - USER: Run 2, router off during a check. The screen shows an error or
  a partial result, and NetScope does not crash. Result: PENDING

After each run, turn the router back on (or reconnect to Wi-Fi), wait for the
network to come back, press "Re-check", and confirm the screen recovers with a full
result.

- [ ] PENDING - USER: After runs 1 and 2, press "Re-check" and confirm a full result.
  Result: PENDING

## Memory

Steps: open Task Manager (Ctrl+Shift+Esc) and select the Details tab. Find
`NetScope.exe` and read its "Memory (active private working set)" column. (Use this
column, not the Processes tab's "Memory" column, so the numbers match each time.)
Note the value before opening Security. Open Security with a Home network, wait for
the first check to finish, then note the value again. Press "Re-check" and note it
once more.

- [ ] PENDING - USER: Memory before opening Security: PENDING. After the first check:
  PENDING. After "Re-check": PENDING. Result: PENDING

### In the tray

Closing the window hides it at once. After 10 minutes in the tray, NetScope closes
the hidden window for good to free its memory, and builds a new one when you open it.
In Task Manager's Details tab, NetScope's window runs as `msedgewebview2.exe`
processes. Other apps use the same name, so add the "Command line" column and count
only the rows that mention `dev.netscope.app`.

- [ ] PENDING - USER: Close NetScope to the tray. Within about a minute its WebView2
  processes use less memory. Before: PENDING. After: PENDING. Result: PENDING
- [ ] PENDING - USER: In a debug build, open devtools and run
  `setInterval(() => console.log(document.visibilityState), 2000)`. Close to the tray
  for 10 s, then reopen. The log shows `hidden` for that time. Result: PENDING
- [ ] PENDING - USER: Open another screen (for example Devices), close to the tray and
  reopen within 10 minutes. The same screen is there, and live data moves again within
  about 5 s. Result: PENDING
- [ ] PENDING - USER: Close to the tray and wait 11 minutes. NetScope's WebView2
  processes are gone, `NetScope.exe` still runs and its tray icon is still there.
  Result: PENDING
- [ ] PENDING - USER: Now click the tray icon. The window opens in about a second, on
  Overview, with live data. Close and minimise still work. Result: PENDING
- [ ] PENDING - USER: Repeat the 11-minute wait, then start NetScope from the Start
  menu instead of the tray. One window opens, and there is still one tray icon.
  Result: PENDING
- [ ] PENDING - USER: After the window was freed, Tray > Quit ends NetScope.
  Result: PENDING
- [ ] PENDING - USER: On Overview, pick 24 h. The "Now" column still changes every few
  seconds. Result: PENDING
