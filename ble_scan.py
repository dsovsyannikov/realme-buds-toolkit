#!/usr/bin/env python3
"""BLE scan/dump tool for Realme Buds RE (see research/known-protocols.md).

Usage:
  python ble_scan.py                      # scan 8s, print all devices
  python ble_scan.py -n buds -s 15        # scan 15s, name contains 'buds'
  python ble_scan.py --mac AA:BB:CC:DD:EE:FF --dump   # connect + GATT dump
  python ble_scan.py --mac ... --dump --notify 10     # also subscribe notifies, 10s
"""
import argparse
import asyncio

from bleak import BleakClient, BleakScanner


def hexb(b: bytes) -> str:
    return " ".join(f"{x:02x}" for x in b)


def _rssi_key(t):
    adv = t[1]
    r = getattr(adv, "rssi", None)
    return r if isinstance(r, (int, float)) else -999


async def scan(args):
    print(f"scanning {args.seconds}s ...")
    found = await BleakScanner.discover(timeout=args.seconds, return_adv=True)
    rows = list(found.values())  # (BLEDevice, AdvertisementData)
    if args.name:
        pat = args.name.lower()
        rows = [t for t in rows
                if pat in (t[0].name or "").lower() or pat in (t[1].local_name or "").lower()]
    if not rows:
        print("no matching devices" + (f" for '{args.name}'" if args.name else ""))
        return
    for d, adv in sorted(rows, key=_rssi_key, reverse=True):
        print(f"{d.address}  rssi={adv.rssi}  name={d.name or adv.local_name!r}")


async def dump(args):
    print(f"connecting to {args.mac} ...")
    async with BleakClient(args.mac, timeout=args.timeout) as client:
        print(f"connected: {client.is_connected}")
        for service in client.services:
            print(f"\n[s] {service.uuid}  ({service.description})")
            for ch in service.characteristics:
                props = ",".join(ch.properties)
                print(f"  [c] {ch.uuid}  props={props}  handle={ch.handle}")
                if "read" in ch.properties:
                    try:
                        val = await client.read_gatt_char(ch)
                        print(f"      read -> {hexb(val)}")
                    except Exception as e:
                        print(f"      read failed: {e}")
        if args.notify:
            print(f"\nsubscribing to all notify characteristics for {args.notify}s ...")

            def mk_handler(uuid):
                def handler(_, data: bytearray):
                    print(f"[nt] {uuid}: {hexb(bytes(data))}")
                return handler

            for service in client.services:
                for ch in service.characteristics:
                    if "notify" in ch.properties or "indicate" in ch.properties:
                        try:
                            await client.start_notify(ch, mk_handler(str(ch.uuid)))
                        except Exception as e:
                            print(f"  subscribe {ch.uuid} failed: {e}")
            await asyncio.sleep(args.notify)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-n", "--name", help="substring filter on device name")
    ap.add_argument("-s", "--seconds", type=float, default=8.0, help="scan duration")
    ap.add_argument("--mac", help="connect to this MAC and dump GATT")
    ap.add_argument("--dump", action="store_true", help="with --mac: dump services/chars")
    ap.add_argument("--notify", type=float, default=0, help="seconds to listen for notifications")
    ap.add_argument("--timeout", type=float, default=20.0, help="connect timeout")
    args = ap.parse_args()
    try:
        if args.mac:
            asyncio.run(dump(args))
        else:
            asyncio.run(scan(args))
    except KeyboardInterrupt:
        raise SystemExit(130)


if __name__ == "__main__":
    main()