# LBF Admin

**Event logs, services and scheduled tasks in one fast window** — part of [LBF Tools](https://github.com/LBF-Tools).

[فارسی](README.fa.md)

- **Events:** System, Application, Setup and Security logs (newest first, up to 200,000 events, loading in the
  background into a virtual list); filter by level and by source or event ID; the selected event's full message in your
  Windows language (or its XML, if its program left no texts). The Security log needs administrator rights.
- **Services:** every service with status, startup type and process ID; start, stop, restart; change the startup type;
  see the executable.
- **Tasks:** the whole Task Scheduler tree (Windows shows some tasks to administrators only) with status, last/next run and last result; enable, disable, run now.
- Stop, restart and disable ask first. What needs administrator rights tells you so — **Restart as administrator** reopens the same view elevated.
  Dates follow the Solar Hijri calendar in the Persian UI.
- **Live:** new events appear at the top as they are written (selection stays put); services and tasks refresh every
  three seconds.
- **Export:** the rows you see (after filters) as CSV for Excel or LibreOffice — events with their full message. Texts that a spreadsheet
  would take for a formula get an apostrophe in front.

`lbfadmin --services` / `--tasks` opens a view directly.

Not included yet: saved queries, service dependencies and signatures, task history.

## Install

Portable: download the zip from [Releases](https://github.com/LBF-Tools/lbf-admin/releases), extract it anywhere and run
`lbfadmin.exe`. The program is not signed yet, so Windows SmartScreen may warn on first start; `SHA256SUMS` on the release
page lets you check the download.

## Uninstall

1. Close the program and delete the folder you extracted it to.
2. To delete your settings and data too, delete `%APPDATA%\LBF\admin` and `%LOCALAPPDATA%\LBF\admin`, as far as they exist.

With a file named `portable` next to the program, its data is in the `data` folder there instead. Preferences shared by all LBF
tools are in `%APPDATA%\LBF\common.toml`.

[Code signing policy](https://github.com/LBF-Tools/.github/blob/main/CODE_SIGNING.md) · [Privacy](https://github.com/LBF-Tools/.github/blob/main/PRIVACY.md)

MIT License.
