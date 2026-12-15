# programma

A clean-sheet Linux application, written in Rust, for the **GQ-4X / GQ-4X4 (PRG-1121)** universal
programmer and its adapters (such as the ADP-098 SPI SOIC16 / DIP8 adapter).

![programma main window](docs/screenshot.png)

- **GUI** (`programma`): chip picker, hex editor, read / verify / blank check / erase / program,
  progress and cancel, protocol trace, raw command console, USB capture analysis.
- **CLI** (`programma-cli`): the same operations for scripts, plus capture and firmware tools.
- **Packages**: `.deb` for Ubuntu 22.04 – 26.04 and `.rpm` for Rocky / Alma / RHEL 8 – 10.
- Runs natively on **Wayland and X11**, under GNOME, KDE Plasma and other desktops
  (egui + winit; file dialogs through the XDG desktop portal).
- A **simulator** behaves like a programmer with a chip in the socket, so everything can be
  tried without hardware: `programma --simulator --chip W25Q16`.

> **Status: hardware support is partial.** See [What works on real hardware](#what-works-on-real-hardware).

## How the GQ-4X4 works, and why firmware is needed

The GQ-4X4 is built around a Cypress EZ-USB FX2 microcontroller with **no firmware of its own**.
It enumerates as a bare FX2 (`04b4:8613`) and the vendor's Windows software uploads 8051
firmware into its RAM each time it connects. That firmware belongs to the vendor, so this project
does not ship it. Instead, programma loads firmware that **you extract from your own copy of the
vendor software**:

1. On Windows, install Wireshark with USBPcap.
2. Start a capture on the USB root hub the programmer is plugged into, **then** start the GQ
   software and let it connect.
3. Save the capture as `.pcapng`.
4. In programma: *Tools → Capture analysis → Open capture… → Import*.
   Or: `programma-cli capture extract my-capture.pcapng`.

The image is saved in `~/.local/share/programma/firmware/` and selected automatically. The
firmware stays loaded until the programmer loses power, so it is uploaded once per plug-in.

## What works on real hardware

The GQ-4X4's command protocol is undocumented. Everything here is built from observed USB
traffic (see [docs/reverse-engineering.md](docs/reverse-engineering.md)).

| Feature | Real GQ-4X4 | Simulator |
| --- | --- | --- |
| Detect programmer, upload firmware, read version and serial | Yes | Yes |
| Read / verify / blank check of 27-series EPROMs | Experimental (address mapping unconfirmed) | Yes |
| SPI 25-series (W25Q…, MX25L…, GD25Q…) read / ID / erase / program | Needs captures | Yes |
| 28 / 29 / 39-series, 24 / 93-series EEPROM | Needs captures | Yes |
| Protocol trace and raw command console | Yes | Yes |

Each missing operation needs one USB capture of the vendor software doing it (for example
reading, erasing and writing a W25Q256 on the ADP-098). With those captures the command
sequences can be added to `crates/gq4x/src/device.rs`. Operations that are not supported yet are
greyed out in the GUI with the reason in the tooltip.

## Install

Download the package for your distribution from the
[releases page](https://github.com/nc-intezra/programma/releases), or from the latest CI run.

```sh
# Ubuntu 22.04 – 26.04
sudo apt install ./programma_*_amd64.deb

# Rocky / Alma / RHEL 8 – 10
sudo dnf install ./programma-*.x86_64.rpm
```

The packages install a udev rule (`/usr/lib/udev/rules.d/60-programma-gq4x.rules`) that gives
the logged-in desktop user access to the programmer. Replug the programmer after installing.

## Releasing

Bump `version` in `Cargo.toml`, add a matching section to [CHANGELOG.md](CHANGELOG.md), and merge
to the default branch. CI builds both packages, test-installs them on every supported release,
and publishes a GitHub Release with the `.deb`, the `.rpm` and `SHA256SUMS`, using the changelog
section as release notes. Pushing a `vX.Y.Z` tag does the same.

## Build from source

Requires Rust 1.95 or newer (`rustup`). No system development packages are needed: USB access is
pure Rust (`nusb`), and graphics libraries are loaded at runtime.

```sh
cargo build --release
./target/release/programma --simulator --chip W25Q16

# packages
cargo install cargo-deb cargo-generate-rpm
cargo deb -p programma                                   # target/debian/*.deb
cargo build --release && cargo generate-rpm -p crates/programma --payload-compress xz   # target/generate-rpm/*.rpm
```

Install the udev rule by hand when running from source:

```sh
sudo install -m 644 packaging/linux/60-programma-gq4x.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

Runtime libraries (installed on any desktop already): libxkbcommon, libxkbcommon-x11,
libwayland-client / -cursor / -egl, libEGL / libGL (Mesa or vendor driver), libX11, libXcursor,
libXi, libXrandr, and an XDG desktop portal for file dialogs.

## Using the CLI

```sh
programma-cli list                                  # connected programmers
programma-cli chips w25q                            # search the chip database
programma-cli --firmware gq4x-fw1-xxxxxxxx info     # upload firmware, show version
programma-cli read  -c 27C256 -o dump.bin
programma-cli write -c W25Q256 firmware.bin         # erase, program, verify
programma-cli verify -c W25Q256 firmware.bin
programma-cli capture dump my-capture.pcapng        # print the command stream
programma-cli --sim write -c W25Q16 test.bin        # try it on the simulator
```

File formats: raw binary, Intel HEX and Motorola S-record, chosen by extension.

## Adding chips

Add entries to `~/.config/programma/chips.toml` in the same format as
[`crates/gq4x/src/chips.toml`](crates/gq4x/src/chips.toml). An entry with the same name as a
built-in chip replaces it.

```toml
[[chip]]
name = "W25Q512"
manufacturer = "Winbond"
family = "spi25"          # eprom27 | eeprom28 | flash29 | spi25 | i2c24 | microwire93
size = "64M"
page_size = 256
sector_size = 4096
jedec_id = "EF4020"
vcc = 3.3
```

## Project layout

```
crates/gq4x/        driver library: USB, FX2 loader, protocol, chip DB, file formats,
                    operations, simulator, capture parser (unit tested)
crates/programma/   GUI (egui) and CLI
packaging/linux/    udev rule, desktop entry, icon, package scripts
docs/               protocol notes and the reverse-engineering workflow
```

## Legal

programma contains no code, firmware or data from the vendor's software. Protocol knowledge comes
from observing USB traffic for interoperability. Licensed under MIT or Apache-2.0, at your option.
