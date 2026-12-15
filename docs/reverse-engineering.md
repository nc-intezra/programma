# GQ-4X4 protocol notes and reverse-engineering workflow

These notes describe what is known about the GQ-4X4's USB protocol and how to extend
programma's hardware support. Everything is derived from USB traffic between the programmer and
the vendor's Windows software. No vendor code is used.

## Hardware and USB

- USB id `04b4:8613` (Cypress EZ-USB FX2, no EEPROM), both before and after firmware load.
- After firmware load the device describes itself as manufacturer "GQ USB", product
  "EPROM Programmer" (read from the firmware's string descriptors).
- Interface 0 has bulk endpoints 0x01 / 0x02 / 0x04 (OUT) and 0x81 / 0x86 / 0x88 (IN),
  64-byte packets. Commands use **0x01 OUT** and **0x81 IN**.

## Firmware upload

Standard FX2 loading, via vendor control request `0xA0` (`bmRequestType` 0x40):

1. `wValue = 0xE600` (CPUCS), data `01`: hold the 8051 in reset.
2. `wValue = address`, data = bytes: write RAM (code, descriptors, interrupt vectors).
3. `wValue = 0xE600`, data `00`: start the 8051.

The vendor software uploads **more than one image** during a session (for example a start-up
image, then another before chip operations). `programma-cli capture extract` saves every image
it finds, with the number of commands that followed each one. Which image is needed for which
chip family is still to be confirmed; the GUI lets you pick the image to use.

## Commands seen so far

| Opcode | Form | Meaning |
| --- | --- | --- |
| `02` | `02 00` → ASCII | Firmware version, e.g. `GQ-4x4 1.0` |
| `18` | `18 00` → ASCII | Serial number |
| `1b` | `1b` → `12 34` | Ping / presence check |
| `1c` / `1d` | `1c RR` → 1 byte, `1d RR VV` | Register read / write (start-up) |
| `7b` / `7a` | `7b 00 00 c8 02`, `7a` + 32 bytes → 32 bytes | Challenge / response at start-up |
| `1a`, `0f`, `17`, `19`, `42` | various | Start-up configuration |
| `56` | several forms | Pin driver configuration before self tests |
| `10` | `10 55 55 55 55` | Pin test pattern |
| `14` | `14` → 1 byte (`ff`) | Status poll (likely over-current) |
| `15` / `16` | single byte | VCC off / on |
| `08` | `08 00` | Mode select, seen before reads |
| `04` | `04 AAAAAAAA LLLLLLLL` | Read `L` bytes from address `A` (big-endian); reply is the data, then one status byte (`00` = OK) |

A read of a 2532 EPROM started at address `0x2000`, not `0`, which suggests the address field
also carries socket or pin-mapping bits. This is why EPROM reading is marked experimental.

## Capturing a new operation

1. Windows PC (or VM with USB pass-through) with the GQ software and Wireshark + USBPcap.
2. Plug in the programmer. Start Wireshark on the matching USBPcap interface.
3. Start the GQ software, select the chip, and do **one** operation (for example *Read*).
4. Stop and save as `.pcapng`. One capture per operation keeps the streams easy to read.
5. Look at it with `programma-cli capture dump file.pcapng`, or in the GUI under
   *Tools → Capture analysis*.

Useful captures for the ADP-098 / W25Q256 combination: connect, read ID, read, erase, program,
verify. For parallel parts: read and program of one 27C, one 28C and one 29/39-series chip.

## Adding an operation

Hardware operations live in `crates/gq4x/src/device.rs` (`HardwareProgrammer`), on top of the
typed commands in `crates/gq4x/src/protocol.rs`. Once a sequence is understood:

1. Add the command encoder to `protocol.rs` with a unit test that checks the exact bytes against
   the capture.
2. Use it in `HardwareProgrammer` (`read_id`, `read_block`, `write_block`, `erase_chip`).
3. Mark the operation as supported in `hardware_support()`.

The simulator (`sim.rs`) and the operation engine (`ops.rs`) need no changes.
