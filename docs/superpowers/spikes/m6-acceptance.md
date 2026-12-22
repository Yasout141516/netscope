# M6 acceptance (Security)

Branch `feat/m6-security`. Every item is PENDING - USER: the agent that wrote this
does not run the app, so you run each step by hand and fill in the `Result` line.
Write what you saw, not what you expected. Do not paste router passwords, SSIDs,
IP addresses or MAC addresses here; say "yes" or "no" or describe the setting.

## Setup

- [ ] PENDING - USER: Build and start NetScope as for M4 and M5 (see
  `m4-acceptance.md`). Result: PENDING

## Home network and first check

Steps: open Devices and mark this network as Home ("Mark this network as Home").
Then open Security from the sidebar and wait for the first check (about 10 s).

- [ ] PENDING - USER: Mark the home network as Home, open Security, wait for the
  first check. The header shows "Checked N devices and your router, … ago" and the
  findings table fills in. Result: PENDING

## Record what each check found

Compare each finding with the router's own admin page (see the next section). Write
what the app says and what the router says. Use "on" or "off", and a number where
asked.

- [ ] PENDING - USER: UPnP. App says: PENDING. Router says: PENDING. Rule count
  (app): PENDING. Result: PENDING
- [ ] PENDING - USER: WPS. App says: PENDING. Router says: PENDING. Result: PENDING
- [ ] PENDING - USER: Wi-Fi encryption. App says: PENDING. Router says: PENDING.
  Result: PENDING
- [ ] PENDING - USER: Admin page over HTTP and HTTPS. App says: PENDING. Router says:
  PENDING. Result: PENDING
- [ ] PENDING - USER: Risky ports (Exposure by device, "Open ports"). App says:
  PENDING. Router says or device check: PENDING. Result: PENDING
- [ ] PENDING - USER: Unknown devices. App says: PENDING. Your own list of devices
  says: PENDING. Result: PENDING

## Check each finding by hand

Do this before you trust any finding. A finding that is wrong is a bug to report,
not something to act on.

- [ ] PENDING - USER: Open the router's admin page (the next section), find UPnP and
  WPS, and confirm each one matches the app's finding in the table above. Result: PENDING
- [ ] PENDING - USER: For at least one "Review" finding, read its "What it is",
  "Why it matters" and "What to do" in the Inspector. Check that the advice is right
  for your network and makes sense. Result: PENDING

## Open router page

Steps: select a finding with a router, then press "Open router page" (or key O).

- [ ] PENDING - USER: "Open router page" opens the router's login page in your normal
  browser (not inside NetScope). Result: PENDING
- [ ] PENDING - USER: NetScope never asks for the router password and never stores
  one. Check the Security screen, the Settings screen and the app's data folder
  (`%APPDATA%\NetScope`) for any password. Result: PENDING

## Mark and ignore findings

Steps: select a finding that is not OK (OK rows cannot be marked). Use the Inspector
buttons "Mark as known" (M) and "Ignore" (I). Pressing a button again undoes it: it
then reads "Known" or "Ignored".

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

- [ ] PENDING - USER: The text "Security checks run on networks you've marked as
  home." shows in the alert, the findings and exposure tables are gone, and no check
  runs. Result: PENDING
- [ ] PENDING - USER: On the non-Home network, the sidebar shows no Review badge for
  Security. Result: PENDING

## Failure cases

Steps: start a check, then during it either disconnect from Wi-Fi or turn the router
off. Repeat once with the router off before opening Security.

- [ ] PENDING - USER: Disconnect from Wi-Fi during a check. The screen shows an error
  or a partial result, and NetScope does not crash or freeze. Result: PENDING
- [ ] PENDING - USER: Turn the router off during a check. The screen shows an error or
  a partial result, and NetScope does not crash. Result: PENDING
- [ ] PENDING - USER: After either failure, reconnect or turn the router on, press
  "Re-check", and confirm the screen recovers with a full result. Result: PENDING

## Memory

Steps: open Task Manager (Ctrl+Shift+Esc), find NetScope under Apps or Details, and
note its Memory (private working set) value. Open Security with a Home network, wait
for the check to finish, then note the value again. Press "Re-check" and note it once
more.

- [ ] PENDING - USER: Memory before opening Security: PENDING. After the first check:
  PENDING. After "Re-check": PENDING. Result: PENDING
