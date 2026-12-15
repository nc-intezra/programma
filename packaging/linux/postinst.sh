#!/bin/sh
# Reload udev so the programmer is accessible without a reboot.
if command -v udevadm >/dev/null 2>&1; then
    udevadm control --reload-rules 2>/dev/null || true
    udevadm trigger --subsystem-match=usb --attr-match=idVendor=04b4 2>/dev/null || true
fi
exit 0
