#!/bin/bash
# StartOS health check, run inside the container: the node's local API
# (loopback only) accepts a connection. Exit 61 is StartOS's "loading".
if (exec 3<>/dev/tcp/127.0.0.1/8787) 2>/dev/null; then
  exit 0
fi
echo "The node is not answering yet (opening its vault and Tor)."
exit 61
