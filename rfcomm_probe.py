#!/usr/bin/env python3
"""Probe RFCOMM (SPP) services exposed by a paired Bluetooth device on Windows.

Lists, for each candidate UUID, the DeviceInformation entries and RFCOMM
connection ids (channel) belonging to the target MAC.

Usage:
  python rfcomm_probe.py                       # default target: realme Buds Air8 Pro
  python rfcomm_probe.py --mac B0:A3:F2:52:1D:21
"""
import argparse
import asyncio
import sys

from winsdk.windows.devices.enumeration import DeviceInformation
from winsdk.windows.devices.bluetooth.rfcomm import RfcommDeviceService

# OPOv1 control-channel candidates (see research/known-protocols.md §2)
CANDIDATES = [
    ("0000079A-D102-11E1-9B23-00025B00A5A5", "ELNK / OPPO v1 primary"),
    ("00001107-D102-11E1-9B23-00025B00A5A5", "OPOv1 fallback"),
    ("00001101-0000-1000-8000-00805F9B34FB", "plain SPP"),
    ("df21fe2c-2515-4fdb-8886-f12c4d67927c", "Fast Pair message stream"),
]


async def probe(mac: str):
    mac_nocolon = mac.replace(":", "").upper()
    any_found = False
    for uuid_str, label in CANDIDATES:
        selector = RfcommDeviceService.get_device_selector_from_uuid(uuid_str)
        infos = await DeviceInformation.find_all_async(selector)
        hits = [i for i in infos if mac_nocolon in (i.id or "").upper()]
        print(f"\n{uuid_str}  ({label})")
        if not hits:
            print("  no RFCOMM service for target MAC")
            continue
        any_found = True
        for info in hits:
            print(f"  device: {info.id}")
            try:
                svc = await RfcommDeviceService.from_id_async(info.id)
                print(f"    connection_id: {svc.connection_id}")
                print(f"    service_name : {svc.service_name}")
            except Exception as e:
                print(f"    from_id_async failed: {e}")
    if not any_found:
        print("\nNo candidate RFCOMM services found for this MAC.")
        print("Device may need to be awake/in case-open, or Windows SDP cache is stale.")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mac", default="28:04:C6:DB:A0:D0",
                    help="target BT MAC (default: realme Buds Air8 Pro on this PC)")
    args = ap.parse_args()
    try:
        asyncio.run(probe(args.mac))
    except Exception as e:
        print(f"error: {e}", file=sys.stderr)
        raise SystemExit(1)


if __name__ == "__main__":
    main()