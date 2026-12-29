# Rigjoule

Live power draw, usage and temperatures for a Windows PC, shown on the taskbar, in a desktop widget and in a detail view.

Download the zip from [Releases](../../releases/latest), unzip it anywhere and run `Rigjoule.exe`. It is one file of about half a megabyte and needs no installer, administrator rights or internet access. Only the optional sensor service below needs those, once, to set up.

- **Taskbar readout:** total watts, then how busy the CPU, integrated GPU, graphics card, hard drives and NVMe drives are, in percent, each with its temperature. Memory shows the amount in use, the total and the percentage, such as `12.5/32 GB (39%)`. The drive figures show the busiest and the hottest drive of each kind. Click for details, right-click for the menu.
- **Detail view:** every reading on one page with no scrolling. It scales to the window, from a 720p screen to 4K. Display options, the electricity price and the allowances are under *Settings*.
- **Desktop widget:** total watts, then usage, temperature and watts for each part, with memory shown as on the taskbar. Drag to move, double-click for details.
- **Tray icon:** shows the current watts, with usage when you point at it. Windows may put it in the `^` overflow at first; drag it out to keep it visible.
- **Minimize or close** the detail view and the app keeps running in the tray. Use *Quit Rigjoule* in the tray menu to stop it.
- `--tray` starts without opening the detail view, `--quit` closes a running copy, and `--dump | more` prints one reading.

**Upgrading from WattBar**, the earlier name of this app: quit WattBar, put `Rigjoule.exe` in the same folder and start it. It takes over the settings, the energy history and *Start with Windows*. If you use the sensor service, press *Install driver* once more to replace the old one.

## Where the numbers come from

| Reading | Source |
|---|---|
| Processor and integrated graphics power | Measured. Intel energy counters, published by Windows. The integrated GPU is taken out of the processor figure, so it is never counted twice |
| Graphics card power, usage, memory, clock and temperature | Measured. NVIDIA driver |
| Processor usage and clock | Measured. Windows, the same figure as Task Manager |
| Integrated graphics usage | Measured. Intel graphics driver |
| Memory use, drive activity, speed and space | Measured. Windows |
| Drive temperatures | Measured. The drives themselves. Hard drives are asked once a minute, and never while asleep |
| Processor and integrated graphics temperature | Measured. The processor's own sensors, through Rigjoule's sensor service. See below |
| Memory power | Estimated. 1 to 3 W per stick, following CPU load |
| Storage power | Estimated. Datasheet or typical watts for each drive, following its activity |
| Motherboard | Estimated. Fixed allowance plus 10% of processor and integrated graphics power for voltage regulator losses |
| Fans and USB devices | Estimated. Fixed allowance |
| Power supply losses | Estimated. 87% efficiency by default |

Desktop PCs rarely have a whole-system power sensor, so the total is an estimate. A plug-in wall meter is the way to check it: adjust the allowances under *Settings* until the two agree.

### Processor and integrated graphics temperature

Only kernel code can read these sensors, so they need a one-time setup: open *Settings* in Rigjoule, press *Install driver* and accept the Windows administrator prompt. Once it is done, *Driver installed* is ticked and the button is disabled. It installs:

- **PawnIO 2.2.0**, a signed open-source driver that runs small signed modules. Rigjoule uses `PawnIO_setup.exe` from its own folder, so this works offline, and downloads it from GitHub if it is missing. Either way the file must match a fixed checksum.
- **Rigjoule sensor service** (`src\service.rs`), in `Program Files\Rigjoule`. Once a second it reads the processor package and integrated GPU temperature registers and hands them to Rigjoule through shared memory. It calls only the modules' read functions and starts with Windows.

`Rigjoule.exe --remove-sensors` removes the service. Remove PawnIO under Windows *Settings > Apps*. Without them, Rigjoule shows `--` for these two temperatures and everything else works.

The two PawnIO modules in `modules\` are built into `Rigjoule.exe`. They come from [PawnIO.Modules 0.2.12](https://github.com/namazso/PawnIO.Modules) under LGPL 2.1; the license is in `PawnIO modules license.txt`.

## Energy history and cost

Rigjoule adds up the estimated total for each day and keeps it in `Rigjoule.history.csv` beside the exe, saved once a minute and on exit. The detail view shows the last 30 days or 12 months. Time when Rigjoule isn't running is not counted.

Cost appears once you enter your price per kWh and currency under *Settings*. There is no built-in price. All periods use the current price, so changing it also changes the cost shown for past days.

## Build

`.\build.ps1` runs the tests, builds the Rust code in `src\` and puts the result in `dist\`. It needs Rust and the Visual Studio C++ build tools. `Rigjoule.exe --render <folder>` draws every view at common screen sizes and lists any text that does not fit.

Settings are kept in `Rigjoule.settings.txt` beside the exe, and errors in `Rigjoule.log`.

## Releases

GitHub Actions tests and builds every push and pull request. To publish a release, raise `version` in `Cargo.toml` (and in `app.rc`) and push to `main`: a version that has no release yet is tagged and published with the driver installer included.

## Code signing policy

Releases are not code-signed yet, so Windows may warn before the first start. The plan is to apply for free signing by [SignPath.io](https://signpath.io), with a certificate from the [SignPath Foundation](https://signpath.org). Once that is in place, these rules apply:

- Only `Rigjoule.exe` is signed, and only when GitHub Actions built it from this repository. The PawnIO installer keeps its own author's signature.
- Every signing request is approved by hand.
- Committer, reviewer and approver: [skhanal-td](https://github.com/skhanal-td).

**Privacy:** this program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it. Its only network use is downloading the PawnIO installer from GitHub, after you press *Install driver* and only if the installer is not already in Rigjoule's folder.

## License

Rigjoule is under the [MIT License](LICENSE). The PawnIO modules built into it are by namazso, under LGPL 2.1, and the PawnIO installer is a separate program with its own license.
