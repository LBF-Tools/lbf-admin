# Changelog

## 0.1.0 — unreleased

- Events (EvtQuery, newest first, background loading into a virtual list, level/text filters, formatted messages or XML).
- Services (status, startup type, PID, binary; start/stop/restart; change startup type).
- Tasks (whole tree; status, last/next run, result; enable/disable/run now).
- Restart as administrator, Solar Hijri dates in the Persian UI, English and Persian UI.
- Live mode (event subscription; 3-second refresh for services and tasks; keeps the selection) and CSV export of the
  filtered rows (events with messages, services with their program).
- Checked before the first release (2027-01-01), fixed:
  - after typing in the filter, and when a service or task disappeared from the list, another row was selected than before,
    and the buttons acted on that one; with several rows selected they acted on the first;
  - Stop, Restart and Disable did not ask;
  - the export looked up every message with a search through the log (up to 30 ms each: the better part of an hour for 100,000
    events), left a half file behind when the target was in use or the program was closed, could be started twice into the
    same file, and wrote texts that a spreadsheet runs as formulas;
  - while a long log was loading, the whole list was filtered again for every 256 events;
  - a log that is damaged or slow ended without a word; services and tasks that could not be read were shown as an empty list;
  - Live never showed a new event, and stayed lit when Windows refused it; Refresh and Live lost the selection;
  - tasks that never ran had "1999-11-30" as their last run; times just before midnight could be shown as 24:00; services and
    tasks whose settings cannot be read were "Manual" or "Ready";
  - every error said that administrator rights were missing; the message of another event could be shown after a log was cleared;
  - Persian: names and folders with a dot or backslash at the wrong end.
- Not yet: saved queries, service dependencies/signatures, task history, Device Manager tab.
