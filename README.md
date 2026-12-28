# LBF Admin

**Event logs, services and scheduled tasks in one fast window** — part of [LBF Tools](https://github.com/LBF-Tools).

[فارسی](README.fa.md)

- **Events:** System, Application, Setup and Security logs (newest first, up to 200,000 events, loading in the
  background into a virtual list); filter by level and by source or event ID; the selected event's full message in your
  Windows language (or its XML).
- **Services:** every service with status, startup type and process ID; start, stop, restart; change the startup type;
  see the executable.
- **Tasks:** the whole Task Scheduler tree with status, last/next run and last result; enable, disable, run now.
- Changes that need administrator rights tell you so — **Restart as administrator** reopens the same view elevated.
  Dates follow the Solar Hijri calendar in the Persian UI.
- **Live:** new events appear at the top as they are written (selection stays put); services and tasks refresh every
  three seconds.
- **Export:** the rows you see (after filters) as CSV for Excel or LibreOffice — events with their full message.

`lbfadmin --services` / `--tasks` opens a view directly.

MIT License.
