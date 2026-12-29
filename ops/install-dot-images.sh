#!/bin/bash
# Run as root with the instance name and dot-image.py path.
set -euo pipefail
[[ $EUID == 0 && $1 =~ ^[a-z][a-z0-9-]{0,31}$ && -f $2 ]]
unit=ae-$1
root=/srv/alexandria-instances/$1
test "$(systemctl show "$unit-admin.service" -p User --value)" = "$unit"
install -m 755 "$2" "$root/bin/dot-image.py"
install -d "/etc/systemd/system/$unit-admin.service.d"
cat >"/etc/systemd/system/$unit-admin.service.d/dot-images.conf" <<EOF
[Service]
Environment=ALEXANDRIA_IMAGE_SOCKET=/run/$unit-dot.socket
EOF
cat >"/etc/systemd/system/$unit-dot.socket" <<EOF
[Socket]
ListenStream=/run/$unit-dot.socket
SocketUser=$unit
SocketMode=0600
Accept=yes
MaxConnections=2
[Install]
WantedBy=sockets.target
EOF
cat >"/etc/systemd/system/$unit-dot@.service" <<EOF
[Service]
ExecStart=/usr/bin/python3 -IB $root/bin/dot-image.py
StandardInput=socket
StandardOutput=socket
StandardError=null
DynamicUser=yes
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectControlGroups=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
CapabilityBoundingSet=
MemoryMax=64M
RuntimeMaxSec=22
EOF
systemctl daemon-reload
systemctl enable --now "$unit-dot.socket"
