"""combridge.py — TCP(0.0.0.0:4444) <-> COM4 (BT SPP, 115200) bridge for WSL2.

Run on Windows (requires: pip install pyserial). One client at a time; holds
COM4 exclusively while running — close Windows-side budgui/clients first.
Windows Firewall may prompt on first run (allow, or bind to the vEthernet (WSL)
adapter IP). In WSL2 connect via:

    WINIP=$(ip route show default | awk '{print $3}')
    socat PTY,raw,echo=0,link=/tmp/budcom TCP:$WINIP:4444
    budgui --port /tmp/budcom

Details and evidence: research/linux-gui-build.md (section c, variant 1).
"""
import socket, serial, threading

def pipe(src, dst):
    try:
        while True:
            data = src.read(256)
            if not data:
                break
            dst.write(data)
            dst.flush()
    except OSError:
        pass
    finally:
        try:
            dst.close()
        except OSError:
            pass

srv = socket.socket()
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("0.0.0.0", 4444))
srv.listen(1)
print("listening on :4444, bridging to COM4")
conn, _ = srv.accept()
port = serial.serial_for_url("COM4", baudrate=115200, timeout=None)
threading.Thread(target=pipe, args=(port, conn), daemon=True).start()
pipe(conn, port)
