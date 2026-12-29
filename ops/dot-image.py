#!/usr/bin/env python3
"""One socket-activated download. Never log signed URLs or send credentials."""
import http.client
import ipaddress
import socket
import ssl
import sys
from urllib.parse import urlsplit

LIMIT = 8 * 1024 * 1024


def target(url):
    if len(url) > 16384 or not url.isascii() or any(ord(c) < 33 for c in url):
        raise ValueError
    parsed = urlsplit(url)
    host = parsed.hostname or ""
    if (parsed.scheme != "https" or parsed.port not in (None, 443)
            or parsed.username is not None or parsed.fragment
            or not (host.endswith(".oaiusercontent.com") or host.endswith(".openai.com")
                    or host == "oaiusercontent.com" or host == "chatgpt.com")):
        raise ValueError
    return host, parsed.path + ("?" + parsed.query if parsed.query else "")


class PublicHTTPS(http.client.HTTPSConnection):
    def connect(self):
        # Connect to the exact address checked, with the original TLS hostname.
        for family, kind, proto, _, address in socket.getaddrinfo(
                self.host, 443, type=socket.SOCK_STREAM):
            ip = ipaddress.ip_address(address[0])
            if not ip.is_global or ip.is_multicast or ip.is_reserved or ip.is_loopback:
                continue
            sock = socket.socket(family, kind, proto)
            try:
                sock.settimeout(8)
                sock.connect(address)
                self.sock = ssl.create_default_context().wrap_socket(sock, server_hostname=self.host)
                return
            except OSError:
                sock.close()
        raise OSError


def fetch(url):
    host, path = target(url)
    conn = PublicHTTPS(host, timeout=8)
    try:
        conn.request("GET", path, headers={"Accept": "image/*", "Connection": "close"})
        response = conn.getresponse()
        if response.status != 200 or (response.length or 0) > LIMIT:
            raise ValueError
        data = response.read(LIMIT + 1)
        if not data or len(data) > LIMIT:
            raise ValueError
        return data
    finally:
        conn.close()


if __name__ == "__main__":
    try:
        sys.stdout.buffer.write(fetch(sys.stdin.buffer.read(16385).decode("ascii")))
    except (OSError, ValueError, http.client.HTTPException):
        pass
