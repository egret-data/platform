# Holds author code back until the network policies hold: TARGET, which no pod of the instance may
# reach, refused 5 times in a row within 60 s. A name that does not resolve proves nothing.
import os, socket, sys, time

host, port = os.environ["TARGET"].rsplit(":", 1)
refused, end = 0, time.monotonic() + 60
while time.monotonic() < end:
    try:
        address = socket.getaddrinfo(host, int(port), type=socket.SOCK_STREAM)[0][4][:2]
    except OSError:
        refused = 0
    else:
        try:
            socket.create_connection(address, 2).close()
            refused = 0
        except OSError:
            refused += 1
    if refused == 5:
        sys.exit(0)
    time.sleep(1)
sys.exit("the network policies do not hold")
