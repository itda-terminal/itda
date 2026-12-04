"""A genuine SFTP protocol server over stdin/stdout, without TCP or SSH.

Used to independently test file operations when loopback sockets are unavailable.
It does NOT validate SSH authentication or connection multiplexing.
"""

import errno
import os
from pathlib import Path
import posixpath
import sys

import paramiko


class Files(paramiko.SFTPServerInterface):
    def __init__(self, server, *, root):
        super().__init__(server)
        self.root = Path(root)

    def local(self, path):
        candidate = self.root / posixpath.normpath("/" + path).lstrip("/")
        if not candidate.resolve().is_relative_to(self.root.resolve()):
            raise PermissionError(errno.EACCES, "Outside fixture root")
        return candidate

    def canonicalize(self, path):
        return (
            "/" + str(self.local(path).resolve().relative_to(self.root.resolve()))
            if path not in ("", ".", "/")
            else "/"
        )

    def list_folder(self, path):
        try:
            result = []
            for entry in self.local(path).iterdir():
                result.append(paramiko.SFTPAttributes.from_stat(entry.lstat(), entry.name))
            return result
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)

    def stat(self, path):
        try:
            return paramiko.SFTPAttributes.from_stat(self.local(path).stat())
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)

    lstat = stat

    def open(self, path, flags, attr):
        if flags & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC):
            return paramiko.SFTP_PERMISSION_DENIED
        try:
            handle = paramiko.SFTPHandle(flags)
            handle.readfile = self.local(path).open("rb")
            return handle
        except OSError as exc:
            return paramiko.SFTPServer.convert_errno(exc.errno)


class StdioChannel:
    def get_transport(self):
        return self

    def get_log_channel(self):
        return "stdio-fixture"

    def get_hexdump(self):
        return False

    def get_name(self):
        return "stdio"

    def recv(self, size):
        return os.read(sys.stdin.fileno(), size)

    def send(self, data):
        return os.write(sys.stdout.fileno(), data)

    def close(self):
        pass


if __name__ == "__main__":
    channel = StdioChannel()
    server = paramiko.SFTPServer(channel, "sftp", paramiko.ServerInterface(), Files, root=sys.argv[1])
    try:
        server.start_subsystem("sftp", channel, channel)
    finally:
        server.finish_subsystem()
